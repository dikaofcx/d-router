# D-router

**D-router** adalah gateway API AI lokal berbasis Rust. Satu endpoint menerima request OpenAI-compatible, lalu memilih provider sesuai alias model, tier fallback, dan prioritas. Dashboard lokal mengelola koneksi serta menampilkan ringkasan pemakaian.

 > Status: fondasi v0.1 dan belum menyamai seluruh cakupan 9Router. Selain gateway, tersedia search bridge SearXNG yang harus dikonfigurasi eksplisit, public-web fetch dengan SSRF/DNS guard dan batas body, serta modul native untuk katalog capability, estimasi quota/biaya, pemeriksaan payload optimizer, validasi media, dan MCP JSON-RPC. Endpoint TTS dan transkripsi OpenAI-compatible kini meneruskan sintesis/transkripsi secara terbatas ke provider yang menyatakan capability; audio/video input, MCP tool execution, remote prompt compression, live vendor quota/pricing sync, dan cloud sync belum tersedia. Analytics lokal memakai tarif USD dari pengguna; OAuth Authorization Code + PKCE tetap generik, bukan login vendor.


## Mulai

Tidak perlu memasang Rust, Cargo, atau compiler di perangkat. Perintah instalasi di bawah menggunakan versi v0.1.23 dan mengambil paket prebuilt untuk tujuh platform. Untuk instalasi yang sudah ada, jalankan `d-router update`: CLI mengambil rilis stabil terbaru dari repo resmi `dikaofcx/d-router`, mencocokkan checksum SHA-256 sebelum memasang binary, dan tidak menurunkan versi. Di Windows, penggantian executable selesai setelah perintah updater keluar; jalankan D-router lagi untuk memakai versi baru. Aset Termux dibangun silang dengan Android NDK; CI tidak menjalankan binary itu di perangkat Termux sungguhan.

Saat startup, konfigurasi yang dimuat diperiksa untuk konflik ID, alias model, capability duplikat, dan target combo yang bermasalah. Temuan dicatat sebagai warning berurutan; D-router tidak mengubah file config atau menghentikan startup, dan pemeriksaan ini tidak menghubungi provider.

Nama arsip berikut sama persis dengan generator rilis. Setiap perintah mengunduh binary prebuilt dan checksum `.sha256`, memverifikasi checksum, mengekstrak arsip, lalu menjalankan launcher—tanpa Cargo atau build lokal.

### Perbarui lewat CLI

```bash
./d-router update
```

Di Windows, jalankan `d-router.exe update`. Perintah ini tidak mengubah konfigurasi atau database lokal; ia hanya mengganti executable setelah unduhan resmi lolos verifikasi checksum.

### Termux ARM64 (aarch64)

```bash
pkg install -y curl tar coreutils && cd "$HOME" && v=0.1.23 && a="d-router-v${v}-termux-aarch64.tar.gz" && u="https://github.com/dikaofcx/d-router/releases/download/v${v}" && curl -fL "$u/$a" -o "$a" && curl -fL "$u/$a.sha256" -o "$a.sha256" && sha256sum -c "$a.sha256" && tar -xzf "$a" && "./d-router-v${v}-termux-aarch64/run.sh"
```

### Linux x86_64

```bash
v=0.1.23; a="d-router-v${v}-linux-x86_64.tar.gz"; u="https://github.com/dikaofcx/d-router/releases/download/v${v}"; curl -fL "$u/$a" -o "$a" && curl -fL "$u/$a.sha256" -o "$a.sha256" && sha256sum -c "$a.sha256" && tar -xzf "$a" && "./d-router-v${v}-linux-x86_64/run.sh"
```

### Linux ARM64 (aarch64)

```bash
v=0.1.23; a="d-router-v${v}-linux-aarch64.tar.gz"; u="https://github.com/dikaofcx/d-router/releases/download/v${v}"; curl -fL "$u/$a" -o "$a" && curl -fL "$u/$a.sha256" -o "$a.sha256" && sha256sum -c "$a.sha256" && tar -xzf "$a" && "./d-router-v${v}-linux-aarch64/run.sh"
```

### Windows x86_64

```powershell
$ErrorActionPreference='Stop'; $v='0.1.23'; $a="d-router-v$v-windows-x86_64.zip"; $u="https://github.com/dikaofcx/d-router/releases/download/v$v"; Invoke-WebRequest "$u/$a" -OutFile $a; Invoke-WebRequest "$u/$a.sha256" -OutFile "$a.sha256"; $sum=((Get-Content "$a.sha256" -Raw) -replace '\s.*$',''); if ((Get-FileHash $a -Algorithm SHA256).Hash.ToLowerInvariant() -ne $sum) { throw 'SHA-256 mismatch' }; Expand-Archive -Path $a -DestinationPath . -Force; & ".\d-router-v$v-windows-x86_64\run.bat"
```

### Windows ARM64 (aarch64)

```powershell
$ErrorActionPreference='Stop'; $v='0.1.23'; $a="d-router-v$v-windows-aarch64.zip"; $u="https://github.com/dikaofcx/d-router/releases/download/v$v"; Invoke-WebRequest "$u/$a" -OutFile $a; Invoke-WebRequest "$u/$a.sha256" -OutFile "$a.sha256"; $sum=((Get-Content "$a.sha256" -Raw) -replace '\s.*$',''); if ((Get-FileHash $a -Algorithm SHA256).Hash.ToLowerInvariant() -ne $sum) { throw 'SHA-256 mismatch' }; Expand-Archive -Path $a -DestinationPath . -Force; & ".\d-router-v$v-windows-aarch64\run.bat"
```

### macOS Intel (x86_64)

```bash
v=0.1.23; a="d-router-v${v}-macos-x86_64.tar.gz"; u="https://github.com/dikaofcx/d-router/releases/download/v${v}"; curl -fL "$u/$a" -o "$a" && curl -fL "$u/$a.sha256" -o "$a.sha256" && shasum -a 256 -c "$a.sha256" && tar -xzf "$a" && "./d-router-v${v}-macos-x86_64/run.sh"
```

### macOS Apple Silicon (aarch64)

```bash
v=0.1.23; a="d-router-v${v}-macos-aarch64.tar.gz"; u="https://github.com/dikaofcx/d-router/releases/download/v${v}"; curl -fL "$u/$a" -o "$a" && curl -fL "$u/$a.sha256" -o "$a.sha256" && shasum -a 256 -c "$a.sha256" && tar -xzf "$a" && "./d-router-v${v}-macos-aarch64/run.sh"
```

Buka dashboard di `http://127.0.0.1:20128`. Server hanya bind ke loopback secara default. Pada Termux/Linux/macOS, konfigurasi default berada di `$HOME/.config/d-router/config.json` dan database di direktori yang sama; pada Windows tanpa environment `HOME`, keduanya berada di folder launcher sebagai `d-router-config.json` dan `d-router-usage.sqlite`. File konfigurasi di Unix diberi permission `0600`.

### Dashboard

Dashboard disajikan langsung oleh binary Rust dan memakai shell Liquid Glass biru dengan sidebar, header halaman, command palette, dialog, dan tema terang/gelap. Tombol tema menyimpan pilihan di browser; tanpa pilihan tersimpan, tema mengikuti preferensi sistem. Di layar kecil sidebar menjadi drawer dengan scrim, dan tombol menu tetap dapat menutupnya dengan Escape.

Semua data dan aksi dashboard memakai endpoint admin Rust yang sudah ada. Tidak ada aplikasi Next.js atau service frontend terpisah.

Saat dijalankan di terminal interaktif, D-router menampilkan menu CLI untuk melihat status (`s`), membuka dashboard (`d`), memperbarui dari rilis stabil GitHub yang checksum-nya diverifikasi (`u`), atau berhenti dengan graceful shutdown (`q`). Tekan huruf pilihan lalu Enter; pembaruan memerlukan konfirmasi `y` dan hanya berjalan setelah server berhenti. Proses non-interaktif tetap langsung menjalankan server tanpa menunggu input. Atur `D_ROUTER_TUI=0` untuk menonaktifkan menu; `NO_COLOR` mematikan warna, sementara `TERM=dumb` memakai bingkai ASCII. Ctrl+C tetap menghentikan server dengan graceful shutdown.

Untuk mengganti port atau lokasi file, atur environment sebelum menjalankan launcher. Contoh shell Unix:

```bash
D_ROUTER_PORT=20129 D_ROUTER_CONFIG="$HOME/d-router.json" D_ROUTER_USAGE_DB="$HOME/usage.sqlite" D_ROUTER_SEARXNG_URL="http://127.0.0.1:8080" ./run.sh
```

`D_ROUTER_SEARXNG_URL` opsional dan mengarah ke root instance SearXNG dengan format JSON diaktifkan. Tanpa variabel ini, `GET/POST /v1/search` mengembalikan `503`. Remote backend wajib HTTPS dan hanya dapat mengarah ke IP publik; HTTP hanya diizinkan untuk loopback. Search tidak meneruskan kredensial.

Build macOS belum ditandatangani/notarized, jadi macOS dapat menampilkan peringatan saat pertama kali dijalankan. Windows juga dapat menampilkan peringatan SmartScreen karena binary belum code-signed; periksa sumber unduhan dan checksum sebelum memilih untuk melanjutkan.

## Backup dan restore database

Sebelum mengubah skema database SQLite yang sudah berisi tabel D-router, startup membuat snapshot konsisten menggunakan SQLite online backup. File backup dan checksum SHA-256 disimpan di folder yang sama dengan database; pada Unix keduanya memakai permission `0600`. D-router memeriksa integritas snapshot, lalu mempertahankan tiga generasi terbaru. Database baru atau skema yang sudah mutakhir tidak menghasilkan backup tambahan.

Jika migrasi gagal, startup berhenti dan backup tidak dipulihkan otomatis. Hentikan proses D-router, lalu jalankan perintah berikut dengan path file backup dan sidecar `.sha256` tetap berada berdampingan:

```bash
./d-router restore /path/usage.sqlite.pre-migration-<timestamp>-<id>.sqlite
```

Tanpa argumen database kedua, restore memakai path dari `D_ROUTER_USAGE_DB` atau lokasi default konfigurasi. Path target dapat diberikan sebagai argumen kedua. Restore memeriksa SHA-256, `PRAGMA integrity_check`, dan keberadaan tabel D-router sebelum mengganti file; backup skema lama tetap diterima agar migrasi dapat dicoba lagi saat startup berikutnya. Jangan jalankan restore saat gateway masih aktif.

## Tambahkan provider

Perintah `d-router doctor` memeriksa konfigurasi, bind/auth, dan readiness SQLite secara offline. Perintah ini hanya membaca file config dan membuka database yang sudah ada secara read-only; tidak membuat database, mengubah file, atau menghubungi provider. Exit code non-zero berarti ada masalah yang memblokir. Endpoint admin `GET /api/doctor` mengembalikan report JSON serupa dan memakai kontrol akses admin yang sama dengan dashboard.

**Test connection** hanya melakukan GET non-inference ke `/models` untuk format OpenAI-compatible/Anthropic, atau `/api/tags` untuk Ollama native; tidak ada prompt yang dikirim dan body respons provider tidak diteruskan ke UI. Bila OAuth mendapat 401/403, D-router mencoba refresh token lalu mengulang GET paling banyak satu kali. API key tidak di-retry. Hasil mempertahankan `ok`, `status`, dan `message` untuk kompatibilitas UI, dengan kategori serta status retry tambahan.

Untuk provider yang mendukung RFC 8628, OAuth Device Authorization dapat dimulai dari dashboard: D-router menampilkan verification URL dan user code, lalu melakukan polling dan menyediakan tombol cancel. Device code tetap berada di server; flow dibatasi 64 state aktif, TTL 30 menit, interval polling 1–60 detik, dan maksimum 600 request token. Poll bersamaan dicegah; cancel yang menang sebelum batas commit menghapus flow saat token endpoint sedang dipanggil, dan token yang kembali setelah flow dibatalkan atau kedaluwarsa tidak disimpan. Jika respons token menyertakan `expires_in`, nilainya harus integer positif; field yang tidak ada tetap diterima. Ini mekanisme generik, bukan OIDC atau adapter provider tertentu; belum ada provider-live test.

Saat menambahkan provider, OAuth dapat diberi policy opsional. `allowed_scopes` menerima token scope satu per entri; scope yang diminta dan scope yang dikembalikan endpoint token harus berada di allowlist sebelum token disimpan. Jika respons token tidak mencantumkan scope, scope yang diminta dipakai untuk pemeriksaan. `allowed_grants` menerima `authorization_code`, `device_code`, dan `refresh_token`; grant yang tidak diizinkan ditolak sebelum flow atau pertukaran token. Daftar kosong berarti menolak semuanya; konfigurasi lama tanpa `oauth.policy` tetap berjalan seperti sebelumnya. Contoh:

```json
"oauth": {
  "scope": "read models:write",
  "policy": {
    "allowed_scopes": ["read", "models:write"],
    "allowed_grants": ["authorization_code", "device_code", "refresh_token"]
  }
}
```

Dashboard menyediakan preset provider bawaan untuk OpenAI, Anthropic, Google Gemini, Groq, Mistral, DeepSeek, xAI, OpenRouter, Together AI, Fireworks AI, Perplexity, Cerebras, Cohere, Vercel AI Gateway, dan Ollama. Pilih **Quick setup** saat menambah provider untuk mengisi nama, base URL, dan format wire secara otomatis; nilai tetap dapat diubah setelahnya.

Vercel AI Gateway memakai format OpenAI-compatible dengan base URL `https://ai-gateway.vercel.sh/v1` dan API key dari dashboard Vercel. ID model gateway ditulis `provider/model`, misalnya `openai/gpt-4.1`.

Dari dashboard pilih **Add provider**, lalu isi nama, base URL, format wire, tier, dan model. Form menyediakan editor model terstruktur: klik **Add custom model** untuk mengisi public alias, upstream model ID, dan batas output; nyalakan hanya capability yang benar-benar didukung. Baris dapat dihapus atau ditambah tanpa mengetik format khusus. Contoh format yang tetap dipakai oleh config JSON dan import:

```text
workhorse=gpt-4.1
fast=gpt-4.1-mini
embedder=text-embedding-3-small | embeddings
tool-model=gpt-4.1 | tools, streaming, structured_output
voice=tts-1 | text_to_speech
notes=whisper-1 | speech_to_text
```

Alias publik harus unik di dalam satu provider; spasi di awal dan akhir diabaikan saat validasi.

Di dashboard, editor model menghasilkan format yang sama secara otomatis. Status **Unknown** mempertahankan perilaku fallback lama untuk mapping tanpa deklarasi; mematikan semua pill menghasilkan deklarasi kosong `| -`. Tombol **+ Model** pada lane membuka dialog model tunggal dengan alur yang sama seperti 9Router: public alias, upstream ID, batas output, pill capability, **Test connection** (satu request chat minimal, hanya untuk model chat OpenAI-compatible), simpan, dan hapus. Semua aksi dialog memakai endpoint Rust `/api/providers/{id}/models`.

Sisi kiri adalah nama publik yang dipakai client; sisi kanan adalah ID model di provider. Sufiks setelah `|` menyatakan capability yang didukung: `tools`, `streaming`, `structured_output`, `embeddings`, `images`, `reasoning_continuity`, `text_to_speech`, atau `speech_to_text`. Mapping tanpa sufiks dianggap belum diketahui dan tetap menjadi kandidat fallback; `| -` menyatakan daftar capability kosong. Saat request memerlukan capability tertentu, mapping yang mendeklarasikan semuanya dicoba lebih dulu, mapping yang diketahui tidak cocok dilewati, dan mapping tanpa deklarasi tetap dapat dipakai sebagai fallback—kecuali TTS dan STT yang masing-masing mensyaratkan deklarasi eksplisit `text_to_speech` atau `speech_to_text`. Untuk reasoning continuity, aturan lebih ketat: hanya mapping yang secara eksplisit mendeklarasikan `reasoning_continuity` pada provider OpenAI-compatible yang eligible. Deklarasi capability lainnya tidak diverifikasi otomatis terhadap provider. Base URL remote harus HTTPS. Provider dengan tier sama dan prioritas sama dirotasi; urutan fallback adalah **Subscription → Cheap → Free**, kemudian nilai prioritas yang lebih kecil dicoba lebih dulu. Maksimal percobaan dapat diatur di dashboard.

Sebelum request chat, test, discovery model, atau pertukaran token OAuth, D-router memeriksa semua alamat hasil DNS dan mengunci koneksi ke alamat yang lolos. Endpoint remote harus mengarah hanya ke IP publik; loopback seperti `http://localhost:11434` tetap diizinkan untuk Ollama lokal, tetapi hostname campuran, IP privat non-loopback, redirect, dan proxy sistem ditolak agar request/kredensial tidak dialihkan ke jaringan internal. Endpoint private di jaringan LAN belum didukung.

### Ollama native `/api/chat` (subset teks + function tools)

Pilih **Ollama native** pada format provider dan masukkan root server, misalnya `http://localhost:11434`. Chat dikirim sebagai `POST /api/chat`; **Test connection** melakukan GET `/api/tags` tanpa inference. Mapping model harus diisi manual—tombol **Discover** hanya tersedia untuk provider OpenAI-compatible. Request memetakan role `system`, `user`, dan `assistant` (role `developer` menjadi `system`) serta `temperature`, `top_p`, `max_tokens` atau `max_completion_tokens` → `num_predict` (jika keduanya diisi, nilainya harus sama), `seed`, dan `stop`. Hanya satu completion didukung; streaming Ollama NDJSON diterjemahkan menjadi OpenAI-compatible SSE. Data `done_reason`, `prompt_eval_count`, `prompt_eval_cached_count`, dan `eval_count` dipakai untuk finish reason serta usage. Baris NDJSON dibatasi 1 MiB, dan baris terakhir tanpa newline tetap diterima.

Function tools OpenAI-compatible memetakan daftar `type: "function"`, `tool_choice` `auto`/`none`, riwayat assistant `tool_calls`, dan hasil `role: "tool"` ke pesan Ollama dengan `tool_name`; respons tool-call kembali sebagai `tool_calls` JSON atau delta SSE. Jika Ollama tidak mengirim ID, D-router memakai `call_<index>` yang stabil untuk deduplikasi stream. Request hanya dirutekan ke model yang mapping-nya secara eksplisit mendeklarasikan capability `tools`. D-router meneruskan deklarasi dan hasil panggilan—**tidak menjalankan tool**; eksekusi tetap dilakukan oleh client.

Batas aman: paling banyak 128 tool definitions dan 128 tool calls kumulatif dalam history/response; indeks call 0–127; total JSON definisi tools maksimal 1 MiB; total argumen JSON pada history maksimal 1 MiB; masing-masing argumen/schema maksimal 1 MiB; nama function dan call ID maksimal 256 byte. `parallel_tool_calls: false` membatasi hasil ke satu call. `tool_choice: "required"`, named choices, response format/schema, gambar/modalitas lain, audio, beberapa completion, serta opsi yang tidak dipetakan tetap ditolak—bukan disajikan sebagai hasil teks. Tes lokal unit dan mock mencakup adapter, routing capability, batas, error, JSON, dan SSE; tidak ada runtime Ollama untuk uji live, jadi hasil ini **mock-tested saja**, bukan bukti kompatibilitas dengan setiap versi/model Ollama.

Setiap provider dapat memiliki beberapa akun kredensial. Dashboard menyediakan **Round-robin** atau **Priority** (angka prioritas lebih kecil dicoba lebih dulu), serta tambah, edit, nonaktifkan, dan hapus akun. API key dan token hanya dapat ditulis—nilai yang tersimpan tidak dikirim kembali ke dashboard atau endpoint admin. HTTP `401`, `402`, `403`, serta `429` tanpa petunjuk kuota yang dikenali memberi cooldown pada akun. Error client berisi frasa quota/rate-limit yang dikenal—termasuk `rate_limit_exceeded`, `tokens per minute`, atau `quota exceeded` pada HTTP `413`/`429`—mengunci hanya pasangan provider/account/alias model itu tanpa mendinginkan akun secara otomatis. Alias lain tetap eligible oleh model lock ini, kecuali snapshot kuota account/provider yang terpisah juga membatasinya. Backoff generik model-scoped mulai 2 detik, berlipat hingga maksimum 5 menit. Untuk kegagalan kuota model-scoped yang dikenali, reset dari header generik `RateLimit-Reset` yang masih fresh dapat dipakai hingga 30 menit; jika reset itu tidak tersedia, `Retry-After` generik tetap dibatasi 5 menit. Reset dari header vendor-specific tidak digunakan untuk lock ini. Error payload biasa seperti HTTP `413` tanpa frasa tersebut tidak dianggap kuota. Config lama dengan `api_key`/`oauth` di level provider tetap dibaca sebagai akun **Default** dan dikonversi hanya saat akun dikelola atau token perlu diperbarui.

### Kandidat endpoint inference per mode kredensial

Endpoint kandidat dapat dikonfigurasi pada `runtime_transport` akun melalui `POST /api/providers/{id}/accounts` atau `PUT /api/providers/{id}/accounts/{account_id}`. Contoh fragmen body:

```json
"runtime_transport": {
  "base_url": "https://api.example.com/v1",
  "url_suffix": "/tenants/{tenant}/regions/{region}",
  "url_parameters": {
    "tenant": "tenant-42",
    "region": "us-west-2"
  },
  "endpoint_candidates": [
    {"auth_mode": "oauth", "base_url": "https://region-a.example.com/v1"},
    {"auth_mode": "oauth", "base_url": "https://region-b.example.com/v1"},
    {"auth_mode": "api_key", "base_url": "https://key-api.example.com/v1"}
  ]
}
```

`url_suffix` boleh berisi placeholder hanya sebagai satu segmen utuh, misalnya `{tenant}`. Nilainya berasal dari `url_parameters`, di-encode sebagai satu segmen path (termasuk slash dan karakter Unicode), lalu diterapkan pada setiap base URL overlay/kandidat. Maksimal delapan parameter; nama harus lowercase dan tidak boleh menyerupai field kredensial, sedangkan nilai harus 1–512 byte tanpa kontrol. Placeholder yang hilang, parameter yang tidak dipakai, atau sintaks parsial ditolak sebelum jaringan. Template tidak dapat mengubah host atau menambahkan query; gunakan hanya ID tenant/project/region non-secret.

Maksimal empat kandidat diterima; D-router hanya memakai kandidat yang `auth_mode`-nya cocok dengan kredensial terpilih, dalam urutan konfigurasi, lalu mencoba `base_url` akun (atau base URL provider) sebagai fallback terakhir. `url_suffix` diterapkan pada setiap base URL. Untuk Chat Completions, embeddings, speech synthesis, transcription, dan panggilan Fusion, kandidat berikutnya dicoba hanya setelah HTTP `401`, `403`, `404`, atau `429`; HTTP `400`, kegagalan jaringan, dan penolakan kebijakan jaringan tidak memajukan kandidat. Setiap URL tetap melewati validasi DNS/SSRF yang sama dan dibatasi deadline request. Preflight provider serta model discovery masih memakai base URL akun/provider biasa, bukan daftar kandidat. Ini mekanisme generik yang dapat dikonfigurasi, bukan adaptor atau parity Kiro 9Router.

Pada editor akun, **Local requests / min** dan **Local burst** adalah batas admission opsional (masing-masing 1–1.000.000 RPM dan 1–1.000 burst; burst default 1 dan harus disertai RPM). GCRA berjalan lokal per provider/account/alias model dan dibagi oleh semua client, pada Chat Completions, Responses, Legacy Completions, Anthropic Messages, embeddings, speech synthesis, serta transcription. Lane yang sedang dibatasi dilewati sebelum menghitung percobaan provider sehingga fallback akun/provider tetap bisa dipakai; bila semua lane eligible dibatasi, gateway mengembalikan HTTP 429 dengan `Retry-After`. Ini pembatas lokal D-router—bukan telemetry atau probe kuota provider—dan berbeda dari managed-key request limits. Konfigurasinya tersimpan, tetapi state GCRA berada di memori proses sehingga penghitung pulih kosong setelah restart. Mengosongkan RPM menonaktifkan kebijakan tersebut.

Mapping model boleh dikosongkan saat membuat provider. Setelah provider OpenAI-compatible disimpan, pilih **Discover** pada lane untuk mengambil ID dari endpoint `/models` menggunakan kredensial provider yang tersimpan lokal; pilih ID yang diperlukan, atur alias publiknya, lalu impor. Alias yang sudah ada pada provider tersebut akan diperbarui. Discovery mengikuti pagination berbasis cursor jika respons menyediakan `has_more: true` bersama `last_id` (dikirim kembali sebagai `after_id`), atau `next_cursor` (dikirim kembali sebagai `cursor`). URL atau nomor halaman pada field umum `next`/`next_page` ditolak; URL arbitrer tidak pernah diikuti. Untuk bentuk cursor yang didukung, `has_more: true` tanpa cursor valid, cursor malformed/berulang, atau batas terlampaui menghasilkan error. Format pagination provider lain tidak diikuti; jika tak ada metadata cursor yang dikenali, endpoint diperlakukan sebagai satu halaman. Setiap halaman dibatasi 1 MiB; seluruh operasi dibatasi 16 MiB, 50 halaman, 500 ID unik, dan 60 detik. Body error upstream tidak ditampilkan. Untuk [Gemini OpenAI compatibility](https://ai.google.dev/gemini-api/docs/openai), gunakan base URL `https://generativelanguage.googleapis.com/v1beta/openai/`. Dukungan fitur endpoint kompatibilitas tetap ditentukan oleh upstream; tidak semua parameter OpenAI dijamin didukung.

## Combo model

Di dashboard, buat combo dengan nama publik unik dan minimal dua target yang sudah ada (Fusion membutuhkan minimal tiga); setiap target menunjuk ke pasangan provider dan alias model tertentu. Pilih **Sequential fallback** (default) untuk selalu memulai dari target pertama, **Round-robin start** untuk memutar target awal pada setiap request, atau **Smart · recent performance** untuk mengurutkan kandidat memakai hasil lokal tujuh hari terakhir. Smart mengurutkan berdasarkan batas bawah Wilson 95% dari tingkat sukses, lalu p95 latency respons sukses; nilai seri mempertahankan urutan konfigurasi. Jika belum ada riwayat tujuh hari untuk combo, urutan konfigurasi dipakai. Ini bukan probing langsung ke provider. Setelah target gagal, request mencoba target berikutnya; cooldown provider/akun dan batas belanja bulanan tetap berlaku. Pengaturan **Maximum provider attempts** membatasi jumlah percobaan per request, sampai maksimum 12. Nama combo dipakai client sebagai nilai `model` dan muncul di `GET /v1/models` selama setidaknya satu target aktif. Provider yang masih dipakai combo tidak dapat dihapus sebelum combo diedit atau dihapus.

Pilih **Strict · first target only** untuk memastikan combo tidak berpindah ke provider/model lain: jika target pertama disabled, cooling, dibatasi cap, tidak mendukung capability request, atau gagal upstream, request berhenti dan mengembalikan kegagalan. D-router masih boleh mencoba akun eligible lain di provider target pertama. Ini adaptasi per-combo (bukan toggle global) dari konsep strict mode yang dijelaskan dalam [dokumentasi routing 9Router](https://github.com/decolua/9router/blob/master/gitbook/content/en/features/smart-routing.md).

Pilih **Fusion · parallel panel + judge** untuk menjalankan target sebelum yang terakhir sebagai panel paralel; target terakhir selalu menjadi judge. Minimal ada dua target panel dan satu target judge. **Maximum provider attempts** harus minimal 3; satu slot dicadangkan untuk judge, sehingga panel yang diluncurkan paling banyak berjumlah `max_attempts - 1` (maksimum keseluruhan tetap 12). Quorum memakai mayoritas dari target panel yang benar-benar diluncurkan. Setelah quorum sukses, D-router mengumpulkan hasil tambahan paling lama 150 ms sebelum meminta judge menyintesis jawaban. Jika mayoritas tidak tercapai tetapi ada panel yang berhasil, hasil yang tersedia tetap dikirim ke judge sebagai graceful degradation. Bila judge tidak tersedia, gagal, atau ditahan batas lokal, jawaban panel sukses pertama dipakai; bila seluruh panel gagal, request mengembalikan kegagalan upstream terakhir. Fusion hanya mendukung Chat Completions non-streaming dengan konten teks biasa; streaming, tools/function calling, images/multimodal, structured output, Anthropic Messages, Responses, legacy Completions, dan embeddings ditolak. Setiap panel/judge memakai satu kredensial eligible dan satu attempt per target (tanpa fallback akun di dalam target) dan dicatat terpisah; satu request dapat membuat beberapa panggilan upstream dan menambah biaya. Ini adaptasi native terbatas yang terinspirasi [Fusion di changelog 9Router](https://raw.githubusercontent.com/decolua/9router/master/CHANGELOG.md), bukan parity; verifikasi D-router memakai mock lokal, bukan provider-live.

Untuk combo, HTTP 4xx upstream yang request-scoped dan bukan error auth, quota, atau retryable (misalnya parameter yang tidak didukung) melewati sisa kredensial pada pasangan provider/alias itu untuk request tersebut, tanpa memberi cooldown, lalu lanjut ke target combo berikutnya. Target berikutnya boleh memakai provider yang sama dengan alias berbeda. Error auth tetap mengikuti fallback akun; quota wording yang dikenali mengunci hanya alias model terkait pada akun itu dan membuat backoff untuk request berikutnya, sedangkan error transient tetap mengikuti cooldown provider/akun. Perilaku ini berlaku pada chat dan embeddings.

### Request routing deadline

Dashboard menyediakan **Request routing deadline** yang dapat diatur pada nilai berapa pun dari 1–1.800 detik (default 300 detik) untuk satu request inference, bukan untuk setiap provider. Pada request non-streaming—Chat Completions, Responses, Anthropic Messages, legacy Completions, embeddings, `/v1/audio/speech`, dan `/v1/audio/transcriptions`—deadline yang sama mencakup routing/fallback hingga respons provider selesai dibaca dan diproses. Jika habis, D-router membatalkan pekerjaan in-flight dan mengembalikan HTTP 504 dengan `error.type: "request_timeout"`; pembatalan deadline lokal itu sendiri tidak menandai provider yang sedang dicoba sebagai unhealthy. Hasil kegagalan dari percobaan sebelumnya tetap mengikuti aturan health biasa. Nilai deadline disimpan di config dan config lama memakai default 300 detik. Untuk request streaming, deadline hanya membatasi routing sampai respons sukses dari provider diterima; setelah body stream diteruskan ke client, deadline global tidak lagi mengawasi durasi stream dan timeout upstream per percobaan yang sudah ada (120 detik) tetap berlaku.

**Capability-aware routing** menerapkan deklarasi pada mapping untuk request chat dengan `stream: true`, function/tool arrays, `response_format.type` bernilai `json_object`/`json_schema`, input gambar, serta pada endpoint embeddings. Gambar JPEG, PNG, GIF, atau WebP dapat dikirim sebagai data URI base64 atau URL HTTPS port 443; maksimal 1 MiB per gambar dan 8 gambar per request. URL hanya di-fetch setelah autentikasi, izin model, dan rate limit lolos. Fetch dibatasi 8 detik, menolak DNS ke IP nonpublik, mem-pin koneksi ke hasil DNS tervalidasi, tidak mengikuti redirect/proxy sistem, dan membatasi streamed-body 1 MiB. `Content-Type` harus didukung dan cocok dengan magic bytes; hasil diubah menjadi base64 sebelum diteruskan. HTTP, port non-443, URL berkredensial/ber-fragment, loopback/private IP, SVG, PDF, audio, video, dan output gambar tidak didukung. Mapping berlabel `images` diprioritaskan; mapping tanpa deklarasi tetap menjadi fallback sesuai aturan umum. Jika hanya ada mapping yang secara eksplisit tidak mendukung kebutuhan itu, request ditolak dengan HTTP 422 (`unsupported_model_capability`). Ini tetap deklarasi konfigurasi, bukan probing otomatis atau jaminan kompatibilitas upstream. **Quota-aware candidate filtering** melewati akun kredensial sampai lima menit setelah `RateLimit-Remaining: 0` valid dilaporkan; reset/`Retry-After` generik dapat menentukan waktu yang lebih cepat, tetap dibatasi lima menit. Akun tanpa snapshot nol yang masih aktif tetap eligible. Ini bukan reservation atomik atau jaminan kuota, sehingga request paralel masih dapat mencapai provider sebelum snapshot berikutnya tersedia. Snapshot level provider tidak memblokir akun lain. **Fusion** tersedia sebagai subset lokal terbatas: baca detail batasan di bagian [Combo model](#combo-model). Untuk request streaming, combo fallback dapat terjadi setelah upstream mengirim HTTP 200 tetapi sebelum respons diteruskan ke client jika preflight terbatas menyelesaikan stream tanpa frame konten; kegagalan setelah stream mulai diteruskan tidak dapat dialihkan ke target berikutnya.

Preflight SSE incremental mengamati maksimum 64 KiB dan paling lama 750 ms; chunk yang sudah dibaca diputar ulang tanpa perubahan. Stream usage-only, format/event provider yang tak dikenali, serta stream yang melewati batas diteruskan tanpa dianggap kosong. Fallback hanya dipicu bila stream selesai dalam batas probe tanpa frame konten.
Untuk `/v1/responses`, reasoning input item mendukung `summary[].text` atau `content[].text` dan `encrypted_content` opak untuk meneruskan state ke pesan assistant berikutnya. Summary dan encrypted payload masing-masing dibatasi 64 KiB; nilai terenkripsi tidak didekripsi atau ditafsirkan. Karena tidak semua provider menerima metadata ini, mapping harus secara eksplisit menambahkan `reasoning_continuity`, dan lane Anthropic tidak dipakai untuk request tersebut. Balasan Chat yang memuat `reasoning_content`/`encrypted_content` diterjemahkan kembali sebagai Responses `reasoning` item; streaming juga mengeluarkan reasoning summary delta/done lifecycle.

Prompt style native opsional tersedia per request untuk Chat, Responses, legacy Completions, dan Anthropic Messages. Pilih `off`, `concise`, `caveman`, `ponytail_lite`, `ponytail_full`, atau `ponytail_ultra` melalui header `x-d-router-prompt-style` (header menang jika body juga menyertakan `d_router_prompt_style`) atau field body `d_router_prompt_style`. Default `off` tidak mengubah prompt; style terpilih disisipkan ke system message dan tidak disimpan antar-request. Instruksinya dibatasi 2 KiB dan dibuat secara lokal, bukan teks upstream yang disalin.

Kegagalan transport dan HTTP `408`, `429`, `502`, `503`, atau `504` memberi provider cooldown runtime. Backoff default bertambah dari 2 detik sampai maksimum 5 menit; `Retry-After` upstream dipakai jika valid dan dibatasi 5 menit. Request berikutnya melewati provider yang masih cooldown, sukses menghapus statusnya, dan dashboard menampilkan sisa waktunya. Cooldown provider hanya in-memory dan reset saat D-router restart; ini bukan quota probe atau reset-window khusus vendor.

Dashboard mencatat `RateLimit-Limit`, `RateLimit-Remaining`, `RateLimit-Reset` (detik relatif), serta `Retry-After` yang valid dari response upstream, dengan snapshot terpisah untuk provider dan akun credential yang benar-benar dipakai. Snapshot disimpan di SQLite lokal dan dipulihkan saat restart. Header yang hilang atau malformed tidak menghapus nilai valid sebelumnya; waktu observasi terakhir tetap ditampilkan. Setelah lima menit, snapshot ditandai stale dan tidak boleh memblokir routing; snapshot provider juga tidak memblokir akun lain. Snapshot akun yang masih fresh dapat melewati akun selama jendela blokir setelah `RateLimit-Remaining: 0`; waktu blokir snapshot quota-routing tetap dibatasi maksimum lima menit. Ini berbeda dari cooldown model-scoped setelah error kuota yang dapat memakai `RateLimit-Reset` generik segar hingga 30 menit; header reset vendor-specific tetap observasional. Parser mengabaikan header multi-policy ambigu dan reset lebih dari setahun. Penulisan SQLite bersifat best-effort agar kegagalan penyimpanan tidak menggagalkan inference. D-router tidak menafsirkan aturan/satuan kuota spesifik vendor, tidak melakukan probe kuota, dan tidak menjamin provider memakai semantik header yang sama.

## Alerts

Panel **Alerts** menampilkan peringatan lokal saat sisa kuota terlapor mencapai ambang (default 20%), provider/akun sedang cooldown, atau estimasi budget bulanan mencapai ambang (default 80%). Deteksi cost spike membandingkan estimasi hari ini dengan rata-rata hari penggunaan sebelumnya dalam enam hari UTC terakhir; perlu sedikitnya tiga hari dengan biaya lengkap. Default-nya memberi peringatan di atas 2× rata-rata, dengan pilihan 3×, 5×, atau off. Data biaya tidak lengkap meniadakan peringatan agar tidak dianggap sebagai nol atau anomali. Ambang dapat diubah di panel dan status alert dapat di-acknowledge atau dibuka kembali; preferensi serta acknowledgement disimpan di `localStorage` browser tersebut. Sinyal kuota hanya memakai header generik yang memang sudah diamati, cooldown berasal dari status runtime lokal, dan peringatan budget hanya muncul jika estimasi lengkap tersedia. Alert tidak melakukan probe atau mengubah routing.

Pada menu **Webhooks**, tujuan HTTPS dapat disimpan untuk mengirim notifikasi secara manual. Tidak ada pengiriman otomatis: tombol **Send test** hanya mengirim event sintetis, sedangkan **Send active alerts** mengirim hingga 25 alert aktif (alert critical lebih dulu) berisi kategori, severity, judul, detail, dan waktu observasi; nama provider/akun dapat muncul dalam detail tersebut. UI melaporkan jumlah yang terkirim serta alert tambahan yang tidak masuk batch. URL disimpan dalam file konfigurasi lokal (termasuk token yang mungkin ada pada path/query) dan tidak pernah dikembalikan oleh API. Lindungi file konfigurasi; secret lokal belum dienkripsi. Remote webhook wajib HTTPS, redirect tidak diikuti, dan tujuan yang mengarah ke IP nonpublik ditolak saat delivery. HTTP hanya diterima untuk loopback lokal.

D-router menerima provider OpenAI-compatible dan Anthropic Messages. Kredensial API key dan OAuth disimpan di file konfigurasi lokal; dashboard tidak pernah mengirimkannya kembali saat menampilkan daftar provider. OAuth Authorization Code + PKCE dan refresh-token generik tersedia, tetapi integrasi login/device-code khusus vendor belum tersedia.

### OAuth Authorization Code + PKCE generik

Gunakan hanya untuk server OAuth 2.0 yang mendukung Authorization Code dengan PKCE S256 dan token JSON standar. Pada **Add provider → OAuth**, isi authorization endpoint, token endpoint, client ID, dan callback URI yang terdaftar persis di server OAuth. Client secret boleh dikosongkan untuk public client; bila diisi, D-router mengirimkannya sebagai `client_secret` di body token request (`client_secret_post`). Scope opsional ditulis dipisahkan spasi. Setelah provider tersimpan, pilih **Authorize** pada lane tersebut dan selesaikan persetujuan di server OAuth.

Untuk konfigurasi default, daftarkan callback `http://127.0.0.1:20128/oauth/callback`. Sesuaikan port/alamat bila instance berbeda. Callback wajib memakai path `/oauth/callback` tanpa query atau fragment; HTTP hanya diizinkan untuk loopback, sedangkan callback HTTPS remote dapat dipakai melalui reverse proxy TLS yang mempertahankan header `Host` asli. State acak berumur lima menit dan hanya bisa dipakai sekali; verifier PKCE tidak dikirim ke browser. Token endpoint harus HTTPS (atau HTTP loopback untuk pengembangan), tanpa query/fragment atau kredensial tertanam. D-router menolak redirect dari token endpoint dan membatasi respons token menjadi 1 MiB.

Respons token harus berupa JSON dengan `access_token`; `refresh_token` dan `expires_in` diterima bila tersedia. Jika `refresh_token` tidak diberikan, D-router mempertahankan token refresh sebelumnya. Bila field Authorization Code mulai dikonfigurasi, endpoint dan callback wajib lengkap saat provider disimpan; konfigurasi refresh-only/manual tetap bisa digunakan tanpa authorization endpoint. Callback hanya menyimpan token dan mengarahkan kembali ke dashboard; token tidak ditampilkan ke browser atau log aplikasi.

Untuk inference Chat/Responses dan embeddings, bila upstream menolak access token OAuth dengan HTTP 401/403, D-router mencoba satu refresh pada akun yang sama, menyimpan token yang dirotasi, lalu mengulang request satu kali sebelum menerapkan fallback biasa. Refresh serentak pada akun yang sama diserialkan.

State dan verifier sementara hanya berada di memori, sehingga restart menggagalkan login yang belum selesai. Token, client secret, dan API key disimpan sebagai plaintext di file konfigurasi lokal; pada Unix file ditulis dengan permission `0600`, tetapi D-router belum mengenkripsi secret-at-rest. Lindungi akun OS dan backup konfigurasi. Endpoint token dipanggil langsung oleh D-router, jadi host-nya harus dapat dijangkau dari mesin gateway.

Ini bukan adaptor vendor: meskipun grant Device Authorization generik tersedia, token format nonstandar, pertukaran client-secret melalui HTTP Basic, token endpoint redirect, pemilihan endpoint dinamis, serta aturan provider-specific tidak didukung. OAuth server/vendor tetap harus mengizinkan callback, grant, scope, dan metode autentikasi tersebut.

## Hubungkan client

Endpoint OpenAI-compatible: `http://127.0.0.1:20128/v1`.

Tanpa API key, endpoint hanya aman dipakai pada host loopback lokal. Untuk meminta autentikasi pada API:

```bash
export D_ROUTER_API_KEY='ganti-dengan-kunci-lokal-yang-kuat'
./run.sh
```

Atau, buka **API Keys** di dashboard dan buat key terpisah untuk setiap aplikasi/client. Pembuatan key menyalakan kewajiban key untuk endpoint `/v1`; key dapat dinonaktifkan atau dicabut tanpa memengaruhi client lain. Saat membuat key atau memilih **Access**, masukkan satu alias model publik per baris untuk membatasi akses ke nama-nama persis tersebut. Daftar kosong berarti semua model; wildcard tidak ditafsirkan. `GET /v1/models` hanya menampilkan alias yang diizinkan, sementara request chat, Responses, legacy completions, Anthropic Messages, embeddings, speech, atau transcription dengan alias di luar daftar ditolak HTTP 403 sebelum mencapai provider. Key terkelola juga dapat diberi batas opsional **inference requests per minute**: batas ini memakai sliding window 60 detik, berlaku untuk chat, Responses, legacy completions, Messages, embeddings, speech, dan transcription (bukan `GET /v1/models`), lalu mengembalikan HTTP 429 dengan `Retry-After` tanpa memanggil provider. Penghitung hanya berada di memori proses dan direset saat D-router restart; ini bukan batas global/distributed. Key bersama `D_ROUTER_API_KEY` tetap tidak dibatasi. Nilai lengkap key terkelola hanya muncul pada respons pembuatan dan tidak dapat dibaca ulang; konfigurasi lokal menyimpan hash SHA-256. Mematikan kewajiban key akan membuka akses `/v1` tanpa autentikasi bila `D_ROUTER_API_KEY` tidak disetel.

Key terkelola juga dapat dibatasi lewat **Allowed provider accounts**. Pilihan ini memakai pasangan provider/account persis dari daftar dashboard dan diterapkan sebelum routing maupun semua retry/fallback, termasuk embeddings. `null`/toggle mati berarti pool bersama seperti key lama; toggle aktif dengan daftar kosong sengaja menolak semua route (fail-closed). `GET /v1/models` dan detail model menyembunyikan alias yang tidak memiliki akun aktif dalam pool key tersebut. Provider/account yang tidak ada, nonaktif, duplikat, atau malformed ditolak saat kebijakan dibuat/diubah. Cursor round-robin akun dibedakan per managed key; cooldown dan snapshot kuota tetap dibagi per provider/account, jadi fitur ini belum mengisolasi breaker atau health state antar-key. Menghapus atau menonaktifkan akun/provider setelah kebijakan disimpan membuat route terkait tidak tersedia sampai ada akun yang diizinkan dan aktif kembali.

Contoh request Chat Completions:

```bash
curl http://127.0.0.1:20128/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -H 'Authorization: Bearer ganti-dengan-kunci-lokal-yang-kuat' \
  -d '{"model":"workhorse","messages":[{"role":"user","content":"Jelaskan Rust ownership dalam satu paragraf."}]}'
```

Endpoint legacy Text Completions juga tersedia untuk client yang masih mengirim `prompt`:

```bash
curl http://127.0.0.1:20128/v1/completions \
  -H 'Content-Type: application/json' \
  -H 'Authorization: Bearer ganti-dengan-kunci-lokal-yang-kuat' \
  -d '{"model":"workhorse","prompt":"Jelaskan Rust ownership dalam satu paragraf.","max_tokens":200}'
```

Endpoint yang tersedia:

Untuk `/api/*`, `D_ROUTER_ADMIN_TOKEN` diperiksa bila disetel; pada mode loopback default, token dapat tidak disetel sehingga akses manajemen tetap lokal. Bind non-loopback selalu mensyaratkan token admin dan sedikitnya satu API key aktif.

| Endpoint | Keterangan |
| --- | --- |
| `GET /livez` | Liveness check tanpa autentikasi; hanya menandakan proses gateway hidup |
| `GET /readyz` | Readiness check tanpa autentikasi; menjalankan probe SQLite lokal read-only tanpa menghubungi provider, dan mengembalikan HTTP 503 bila storage sibuk atau tidak tersedia |
| `GET /healthz` | Health check lama tetap tersedia untuk kompatibilitas |
| `GET /v1/models` | Alias provider dan combo yang punya target aktif; memakai API key bila dikonfigurasi |
| `GET /v1/models/{model}` | Mengambil detail satu alias provider/combo yang terlihat; model yang tidak ada atau tidak diizinkan untuk key client mengembalikan HTTP 404 |
| `POST /v1/chat/completions` | Chat Completions; streaming diteruskan ke provider OpenAI-compatible atau diterjemahkan dari Anthropic. Meneruskan data URI gambar tervalidasi atau mengambil URL HTTPS gambar secara terbatas, lalu mengirimkannya inline ke provider yang mendeklarasikan atau belum mendeklarasikan `images` |
| `POST /v1/responses` | OpenAI Responses API stateless untuk teks, gambar inline/URL HTTPS terbatas, function tools, serta reasoning continuity terbatas; input `instructions`, message items, reasoning items, function calls/outputs, dan tool choice dipetakan ke chat. Reasoning continuity memerlukan capability eksplisit `reasoning_continuity` pada mapping OpenAI-compatible; summary dan encrypted payload dibatasi masing-masing 64 KiB. Mendukung JSON/text format dan validasi output `text.format.type=json_schema` non-streaming (schema maksimal 256 KiB, hanya `$ref` lokal, pola regex linear-time tanpa lookaround/backreference, output upstream maksimal 8 MiB). Streaming dengan JSON Schema ditolak; output provider yang tidak valid atau terlalu besar mengembalikan typed 502 tanpa retry/repair; output incomplete tetap berstatus incomplete dan respons function-call-only dilewati dari validasi teks. Stateful response chaining, stored responses, file ID, multimodal selain gambar, dan built-in tools ditolak |
| `POST /v1/completions` | Legacy Text Completions; menerima satu prompt string (atau array berisi satu string) dan `max_tokens`, `temperature`, `top_p`, `stop`, dengan streaming teks melalui chunk `text_completion.chunk`. Banyak prompt/pilihan, tool call, `echo`, `logprobs`, `suffix`, serta parameter legacy yang tidak dipetakan ditolak, bukan diabaikan |
| `POST /v1/embeddings` | Embeddings OpenAI-compatible; memakai alias model, akun/fallback, dan usage logging. Meneruskan `input`, `dimensions`, serta `encoding_format` (`float` atau `base64`); tidak mendukung streaming atau provider Anthropic |
| `POST /v1/audio/speech` | Bounded OpenAI-compatible TTS; mapping harus secara eksplisit mendeklarasikan `text_to_speech` dan memakai provider OpenAI-compatible. Menerima `model`, `input` (maksimum 4.000 karakter), `voice`, `response_format` (`mp3`, `wav`, `opus`, `aac`, `flac`, `ogg`, atau ekstensi JSON base64), `speed` 0,25–4,0, serta `instructions` opsional maksimum 1.000 karakter. Default mengembalikan bytes audio dengan MIME type sesuai format; `response_format=json` mengembalikan `{ "audio": "<base64>", "format": "mp3" }`. Audio upstream dibatasi 50 MiB. Fallback hanya untuk HTTP 401/403/404/429; error transport, HTTP 5xx, dan respons audio invalid/terlalu besar tidak memicu sintesis ulang untuk menghindari panggilan ganda. Scope managed key: `audio_speech`; TTS tidak didukung oleh combo Fusion |
| `POST /v1/audio/transcriptions` | Bounded OpenAI-compatible speech-to-text; mapping harus secara eksplisit mendeklarasikan `speech_to_text` dan memakai provider OpenAI-compatible. Menerima `multipart/form-data` dengan `file` audio maksimum 25 MiB serta field `model`, `language`, `prompt` (maksimum 4.000 karakter), `response_format` (`json`, `text`, `srt`, `vtt`, atau `verbose_json`), `temperature` 0–1, dan `timestamp_granularities[]` (`word`/`segment`, hanya untuk `verbose_json`). Respons provider diteruskan dengan content type yang aman dan batas 16 MiB; tidak ada pembuatan subtitle lokal. Fallback hanya untuk HTTP 401/403/404/429; error transport, HTTP 5xx, dan respons invalid/terlalu besar tidak mengulang transkripsi. Scope managed key: `audio_transcription`; STT tidak didukung oleh combo Fusion |
| `GET/POST /v1/search` | Pencarian web/news/images lewat SearXNG konfigurasi; menerima query, kategori, rentang waktu, page, batas hasil, dan filter domain include/exclude. Scope managed key: `web_search`. Nonzero `offset` ditolak karena SearXNG menyediakan page, bukan kontrak offset yang stabil; site operators dikirim ke backend dan hasil tetap diperiksa lokal |
| `POST /v1/web/fetch` | Mengambil URL HTTP(S) publik tanpa redirect dengan DNS/IP pinning; hanya konten HTML/text-like, body maksimum 2 MiB dan output 200.000 karakter. Scope managed key: `web_fetch` |
| `POST /v1/messages` | Anthropic Messages; image source `url` HTTPS terbatas dinormalisasi menjadi base64 sebelum diteruskan ke provider Anthropic atau diterjemahkan ke OpenAI-compatible |
| `GET /api/settings` | Membaca pengaturan routing dan transformasi, termasuk `request_timeout_seconds`; admin token diperlukan |
| `PUT /api/settings` | Memperbarui pengaturan dashboard; `request_timeout_seconds` opsional dan dibatasi 1–1.800 detik (default 300); admin token diperlukan |
| `GET /api/logs` | 200 request terbaru beserta semua percobaan upstream per request, berurutan; hanya metadata, termasuk rincian cache/reasoning upstream bila tersedia; admin token diperlukan |
| `GET /api/analytics?period=24h\|7d\|30d\|all` | Analytics lokal per model/provider/hari, termasuk total token cache/reasoning, jumlah attempt yang melaporkan tiap field, dan estimasi biaya USD atau `null` bila tarif/usage tidak lengkap; admin token diperlukan |
| `GET /api/latency?period=24h\|7d\|30d\|all` | Latency lokal per provider/model: p50, p95, jumlah attempt dan success rate; hanya membaca riwayat tersimpan, admin token diperlukan |
| `GET /api/budget` | Ringkasan biaya estimasi bulan berjalan (UTC), breakdown per model/provider/hari, limit bulanan, dan estimasi harian bergulir untuk Alerts; admin token diperlukan |
| `PUT /api/budget` | Menyimpan `monthly_budget_usd` positif atau `null` untuk menghapus limit; admin token diperlukan |
| `GET /api/alerts/webhook` | Mengembalikan apakah tujuan webhook tersimpan; URL tidak dikembalikan; admin token diperlukan |
| `PUT /api/alerts/webhook` | Menyimpan URL HTTPS atau HTTP loopback untuk delivery alert manual; admin token diperlukan |
| `DELETE /api/alerts/webhook` | Menghapus tujuan webhook tersimpan; admin token diperlukan |
| `POST /api/alerts/webhook/test` | Mengirim event tes sintetis ke tujuan tersimpan; admin token diperlukan |
| `POST /api/alerts/webhook/send` | Mengirim batch maksimal 25 alert aktif berisi metadata terbatas; admin token diperlukan |
| `PUT /api/providers/{id}/budget` | Menyimpan cap USD bulanan positif per provider, atau `null` untuk menghapusnya; admin token diperlukan |
| `POST /api/providers/{id}/test` | Menjalankan GET `/models` tanpa inference, atau GET `/api/tags` untuk Ollama; hasil menyertakan receipt sementara berisi provider/account ID, jenis probe, status HTTP, latency, dan waktu UTC. Body provider maupun credential tidak dikembalikan; admin token diperlukan |
| `GET /api/model-prices` | Daftar tarif model yang disimpan lokal; admin token diperlukan |
| `PUT /api/model-prices/{model}` | Membuat atau memperbarui tarif USD input/output per sejuta token; admin token diperlukan |
| `DELETE /api/model-prices/{model}` | Menghapus tarif model; admin token diperlukan |
| `GET /api/client-keys` | Daftar metadata key client dan status kewajiban autentikasi; nilai rahasia/hash tidak dikembalikan; admin token diperlukan |
| `POST /api/client-keys` | Membuat key untuk satu client; menerima `allowed_models` opsional dan `requests_per_minute` opsional (1–100000; kosong berarti tanpa batas); nilai lengkap hanya muncul pada respons ini; admin token diperlukan |
| `PUT /api/client-keys/{id}` | Mengaktifkan atau menonaktifkan key client; admin token diperlukan |
| `PUT /api/client-keys/{id}/models` | Mengganti daftar `allowed_models`; daftar kosong mengizinkan semua model; admin token diperlukan |
| `PUT /api/client-keys/{id}/access` | Mengganti `allowed_models`, `requests_per_minute`, dan `allowed_endpoints` (`models_read`, `chat_completions`, `legacy_completions`, `responses`, `anthropic_messages`, `embeddings`, `audio_speech`, `audio_transcription`, `web_search`, `web_fetch`) sekaligus; daftar endpoint kosong berarti tidak ada endpoint `/v1` yang diizinkan; admin token diperlukan |
| `DELETE /api/client-keys/{id}` | Mencabut key client; admin token diperlukan |
| `PUT /api/client-keys/settings` | Mengatur apakah endpoint `/v1` mewajibkan key terkelola; admin token diperlukan |
| `GET /api/combos` | Daftar combo model, termasuk `sticky_limit`; admin token diperlukan |
| `POST /api/combos` | Membuat combo; nama dan semua target divalidasi terhadap provider/model yang ada. `round_robin` menerima `sticky_limit` bilangan bulat 1–1.000 dan default 1 |
| `PUT /api/combos/{id}` | Mengganti nama, strategi (`sequential`, `round_robin`, `smart`, `session_sticky`, `strict`, atau `fusion`), atau urutan target combo. Saat strategi `round_robin`, nilai `sticky_limit` 1–1.000 menentukan berapa request berurutan yang dimulai dari tiap target; klien lama yang menghilangkan field saat update mempertahankan nilai tersimpan |
| `DELETE /api/combos/{id}` | Menghapus combo |
| `GET /api/providers/{id}/accounts` | Daftar metadata akun tanpa nilai rahasia, termasuk `admission_requests_per_minute` dan `admission_burst`; admin token diperlukan |
| `POST /api/providers/{id}/accounts` | Menambahkan akun credential; menerima RPM admission opsional (1–1.000.000) dan burst (1–1.000, hanya bila RPM diatur); admin token diperlukan |
| `PUT /api/providers/{id}/accounts/{account_id}` | Mengedit akun, mengganti key bila diisi, menonaktifkannya, atau mengubah batas admission lokal; admin token diperlukan |
| `DELETE /api/providers/{id}/accounts/{account_id}` | Menghapus akun credential; admin token diperlukan |
| `PUT /api/providers/{id}/accounts/selection` | Memilih `round_robin` atau `priority`; admin token diperlukan |
| `POST /api/providers/{id}/oauth/start` | Memulai Authorization Code + PKCE untuk akun OAuth yang dikonfigurasi; admin token diperlukan |
| `POST /api/providers/{id}/oauth/device/{flow_id}/poll` | Mem-poll grant Device Authorization generik untuk flow aktif; respons tidak pernah mengirim device code ke browser; admin token diperlukan |
| `DELETE /api/providers/{id}/oauth/device/{flow_id}` | Membatalkan flow Device Authorization dan mencegah hasil exchange terlambat dipersist jika pembatalan menang sebelum commit; admin token diperlukan |
| `POST /api/providers/{id}/models/discover` | Mengambil ID dari `/models` provider OpenAI-compatible; respons sukses di-cache lokal 60 detik per provider/akun/credential. Tambahkan `?refresh=true` untuk melewati cache; admin token diperlukan |
| `POST /api/providers/{id}/models/import` | Menambah atau memperbarui alias model provider; admin token diperlukan |
| `POST /api/providers/{id}/models` | Menambah atau memperbarui satu mapping model; `original_alias` opsional untuk rename. Validasi alias/upstream, capability unik, max output, konflik combo, dan batas 512 mapping; admin token diperlukan |
| `DELETE /api/providers/{id}/models?alias=...` | Menghapus satu mapping model berdasarkan alias; alias yang masih dipakai combo ditolak; admin token diperlukan |
| `POST /api/providers/{id}/models/test` | Mengirim satu request chat minimal (`max_tokens: 5`) ke provider OpenAI-compatible untuk menguji model kustom; tidak mencatat usage atau mengubah cooldown; admin token diperlukan |
| `GET /api/native/catalog` dan `POST /api/native/catalog/check` | Membaca capability yang berasal dari konfigurasi atau memeriksa kelayakan request, termasuk status provider aktif; tidak melakukan probing; admin token diperlukan |
| `POST /api/native/optimizer/inspect` | Menampilkan ukuran payload dan path/panjang kandidat string hasil tool; isi prompt/hasil tidak dikembalikan dan belum ada kompresi otomatis; admin token diperlukan |
| `POST /api/native/usage/normalize` dan `/api/native/usage/estimate` | Menormalkan snapshot quota dengan validasi tipe ketat atau menghitung biaya dari tarif/token yang dikirim pemanggil; tidak mengubah data tersimpan; admin token diperlukan |
| `POST /api/native/media/inspect` | Memvalidasi MIME, sumber/ukuran/durasi body, speech/transcription, dan invariants job; tidak mengunggah media ke provider atau menjalankan inference; admin token diperlukan |
| `POST /api/native/mcp/inspect` | Memeriksa envelope JSON-RPC/MCP dan tool arguments terhadap JSON Schema lokal; tidak menjalankan tool, command, stdio, atau network operation; admin token diperlukan |
| `GET /oauth/callback` | Callback terdaftar; memvalidasi state/host, menukar code, lalu menyimpan token |
| `/api/*` | Dashboard, konfigurasi provider, status cooldown, setting, dan log metadata |

### Speech-to-text

Mapping model yang akan dipakai harus dideklarasikan dengan capability `speech_to_text` pada provider OpenAI-compatible, misalnya `notes=whisper-1 | speech_to_text`. Request memakai `multipart/form-data` dengan file audio dan field OpenAI transcription yang didukung:

```bash
curl http://127.0.0.1:20128/v1/audio/transcriptions \
  -H 'Authorization: Bearer ganti-dengan-kunci-lokal-yang-kuat' \
  -F model=notes \
  -F file=@meeting.mp3 \
  -F response_format=json
```

D-router memvalidasi field, mengganti nama model dengan ID upstream, lalu meneruskan multipart ke provider. Respons provider dikembalikan sebagai bytes dengan content type aman (`application/json`, `text/*`, atau `application/x-subrip`) dan tanpa cache, sehingga `response_format=text`, `srt`, `vtt`, dan `verbose_json` mengikuti dukungan upstream. Batas lokal: file 25 MiB, respons 16 MiB, prompt 4.000 karakter, `temperature` 0–1, maksimal dua `timestamp_granularities[]` untuk `verbose_json`, dan 32 field multipart. Field lain ditolak. Mapping harus eksplisit; provider Anthropic/Ollama dan combo Fusion belum mendukung lane ini. Fallback endpoint/akun/provider hanya untuk HTTP 401/403/404/429; transport error, HTTP 5xx, respons kosong, atau respons terlalu besar tidak mengulang transkripsi. Scope managed key: `audio_transcription`.

### Streaming

Empat endpoint inference (`/v1/chat/completions`, `/v1/messages`, `/v1/completions`, dan `/v1/responses`) menerima `"stream": true`. Untuk Chat Completions dan Anthropic Messages, OpenAI-compatible ke OpenAI-compatible diteruskan apa adanya; lintas format, D-router menerjemahkan event SSE teks dan function/tool-call secara bertahap tanpa menampung seluruh jawaban. Responses menghasilkan event lifecycle, text delta, function-call arguments, dan `response.completed`; usage diminta ke upstream secara internal dan disertakan dalam response terminal bila dilaporkan. Legacy Text Completions hanya mengeluarkan chunk `text_completion.chunk` berisi teks, finish reason, dan usage bila tersedia; response tool-call/non-teks yang tidak dapat direpresentasikan sebagai teks dikembalikan sebagai error SSE yang jelas, lalu stream ditutup dengan `[DONE]`. Alias model tetap menjadi model yang terlihat client. Analytics membaca usage chunk OpenAI-compatible (`prompt_tokens`/`completion_tokens`, atau `input_tokens`/`output_tokens`) dan event usage Anthropic (`message_start`/`message_delta`), lalu memperbarui jumlah token pada record request yang sama di SQLite. Hanya metadata agregat request dan jumlah token yang disimpan—bukan isi prompt, response, atau kredensial. Untuk request Chat Completions OpenAI ke provider Anthropic, set `"stream_options":{"include_usage":true}` bila ingin chunk usage final pada stream yang diterima client. Endpoint Legacy Text Completions dan Responses meminta usage upstream secara internal. Jika upstream tidak mengirim usage, token yang tidak dilaporkan tetap bernilai 0; D-router tidak menebak atau menghitungnya sendiri. Konten media/non-teks dan ekstensi event khusus provider belum diterjemahkan.

Responses hanya menerima input teks stateless dan function tools. `previous_response_id`, penyimpanan response, reasoning-specific fields, input/output gambar-audio-video, built-in tools seperti web search, serta opsi yang tidak dipetakan ditolak eksplisit; response history tidak disimpan. Function tool arguments diteruskan sebagai JSON string dan response dapat memuat text message serta function-call item.

### Rincian usage upstream

D-router mencatat cached input, cache creation, dan reasoning token counts yang upstream laporkan dari OpenAI Chat Completions/Responses dan Anthropic Messages, termasuk event usage pada SSE. Nilai yang tidak dilaporkan tetap `null`, berbeda dari nilai eksplisit `0`; alias field yang setara dipilih menurut prioritas, tidak dijumlahkan. Update streaming menambahkan rincian itu ke record attempt yang sama di SQLite.

Dashboard analytics dan request log menampilkan rincian yang diketahui; analytics/CSV juga menyertakan coverage jumlah attempt yang melaporkan tiap field. Database lama dimigrasikan dengan backup sebelum perubahan skema, dan data historis tanpa rincian tetap tidak diketahui. Rincian source JSON path belum disimpan.

Rincian cache/reasoning ini bersifat observasional. Estimasi biaya tetap menggunakan tarif input/output yang disimpan; tarif diskon cache, cache creation, atau reasoning khusus tidak diterapkan.

### Estimasi biaya

Di **Model prices** pada dashboard, masukkan tarif input dan output dalam USD per 1 juta token untuk setiap nama model publik yang dipakai client. Tarif sepenuhnya berasal dari pengguna: D-router tidak mengambil daftar harga provider. Tarif aktif dipakai saat menghitung riwayat SQLite untuk rentang waktu yang dipilih, sehingga perubahan tarif juga memengaruhi perhitungan historis.

Biaya hanya ditampilkan jika tarif model tersedia dan kedua hitungan token benar-benar dilaporkan untuk setiap percobaan upstream dalam grup tersebut. Jika tarif tidak diatur atau usage tidak lengkap (termasuk record lama yang tidak menandai apakah usage pernah dilaporkan), nilai biaya ditampilkan sebagai **Unavailable**—bukan nol atau tebakan. Analytics mengelompokkan berdasarkan alias publik di request, bukan model upstream yang mungkin dipilih oleh provider/combo; angka ini estimasi berdasarkan tarif yang kamu masukkan, bukan invoice provider.

Di **Cost & Budget**, D-router merangkum estimasi dari awal bulan kalender UTC hingga saat ini, lalu membandingkannya dengan limit global opsional yang tersimpan di konfigurasi lokal. Limit global ini hanya indikator visual; mencapainya tidak menghentikan routing.

Di **Latency Insights**, pilih rentang waktu untuk melihat p50 dan p95 durasi upstream serta success rate per provider/model, dihitung dari attempt yang tersimpan di SQLite. Durasi streaming berhenti saat response headers pertama diterima, bukan ketika seluruh stream selesai. Catatan lama berdurasi nol tetap masuk jumlah attempt dan success rate, tetapi tidak dihitung sebagai sampel latency; halaman ini hanya membaca riwayat lokal dan tidak mengirim request ke provider.

Di **Provider spending caps**, setiap provider dapat diberi cap USD bulanan. Spend dihitung lintas seluruh model dan attempt upstream provider itu sejak awal bulan UTC. Saat estimasi mencapai atau melewati cap, lane tersebut dilewati untuk request baru dan router mencoba provider eligible lain; jika semua lane yang cocok terkena cap, API mengembalikan HTTP 429. Jika ada usage bulan ini tetapi harga model atau token usage lengkap tidak tersedia, provider bercap dilewati secara fail-closed; jika akibatnya tidak ada lane lain, API mengembalikan HTTP 503. Tanpa riwayat request bulan ini, spend dianggap `$0`.

Cap ini tetap estimasi, bukan batas tagihan provider: harga berasal dari input pengguna, hanya attempt dengan harga dan kedua hitungan token yang dilaporkan yang dapat dihitung, dan request yang sudah berjalan (termasuk beberapa request bersamaan) dapat membuat spend melewati cap sebelum pencatatan berikutnya.

## Bind ke jaringan

Jangan mengekspose dashboard atau gateway tanpa perlindungan. Untuk bind non-loopback, D-router **menolak start** kecuali tersedia minimal satu key API aktif (`D_ROUTER_API_KEY` atau key terkelola di dashboard) dan `D_ROUTER_ADMIN_TOKEN`. Contoh berikut memakai key lingkungan bersama:

```bash
export D_ROUTER_HOST=0.0.0.0
export D_ROUTER_API_KEY='kunci-untuk-client-ai'
export D_ROUTER_ADMIN_TOKEN='token-berbeda-untuk-dashboard'
./run.sh
```

Dashboard meminta `D_ROUTER_ADMIN_TOKEN` saat pertama kali memanggil API; token hanya disimpan di `sessionStorage` tab browser tersebut. Letakkan D-router di belakang TLS/reverse proxy bila diakses dari jaringan. Jangan commit file konfigurasi atau kredensial.

> Catatan penyimpanan: konfigurasi saat ini memakai JSON lokal berpermission `0600` di Unix, bukan enkripsi-at-rest. Lindungi akun OS dan backup file konfigurasi dengan semestinya.

## Fitur v0.1
- OpenAI Responses API stateless untuk teks, function tools, dan input gambar inline atau URL HTTPS terbatas, termasuk adapter request/response dan SSE event stream; input stateful serta built-in tools ditolak.
- OpenAI Chat Completions, legacy Text Completions untuk satu prompt dengan streaming teks, embeddings OpenAI-compatible, serta daftar dan detail model alias.
- Adaptasi request/response dasar antara OpenAI Chat dan Anthropic Messages, termasuk tool calls non-streaming.
- Anthropic `POST /v1/messages/count_tokens` memberi `{input_tokens}` dari estimasi lokal UTF-16-karakter/4 tanpa panggilan provider; memakai scope endpoint/model dan rate limit key Anthropic Messages. Ini bukan tokenizer Claude, tidak akurat untuk biaya, dan gambar/PDF hanya diperkirakan dari teks payload.
- **Normalisasi output terminal (opt-in, terbatas):** saat kedua toggle cleanup aktif dan metadata secara eksplisit mengenali command shell yang didukung, hasil 1 KiB–10 MiB dapat menghapus ANSI CSI/OSC lengkap, menyisakan frame terakhir dari redraw `\r`, dan merapikan spasi akhir. Hanya hasil yang lebih pendek dipakai; LF/CRLF dipertahankan, escape tak lengkap tetap utuh, autodeteksi dari isi saja dan tool baca file tidak memicu normalisasi. Ini pengolahan byte, bukan ukuran penghematan token.
- Gambar input diterjemahkan antara OpenAI Chat, OpenAI Responses `input_image`, dan Anthropic Messages `image` dari base64 data URI atau URL HTTPS port 443. URL memakai DNS validation/pinning, menolak IP nonpublik, tidak mengikuti redirect/proxy, timeout 8 detik, cap streamed-body 1 MiB, serta validasi Content-Type dan signature JPEG/PNG/GIF/WebP; batasnya 1 MiB per gambar dan 8 gambar per request. HTTP, port non-443, file ID, SVG, PDF, audio/video, serta output gambar tidak didukung. URL baru diambil setelah autentikasi, pemeriksaan model, dan rate limit; routing memerlukan capability `images` pada model tujuan.
- Provider custom dengan API key, generic OAuth 2.0 Authorization Code + PKCE, atau refresh-token.
- Fallback Subscription → Cheap → Free, prioritas, dan round-robin di antara lane yang setara; akun per provider dapat dipilih round-robin atau prioritas, masing-masing dengan cooldown dan fallback; combo bernama mendukung sequential fallback, round-robin dengan `sticky_limit` 1–1.000 (default 1), smart ranking lokal, session-sticky, strict first-target, atau Fusion. Sticky limit hanya mengatur target awal per sejumlah request; fallback ke target berikutnya tetap berjalan dalam request yang mengalami upstream error. Cursor hanya di memori dan reset saat combo diubah/dihapus atau proses restart.
- **Kuota untuk combo Smart (subset):** hanya snapshot generik `RateLimit-*` provider yang masih segar (maksimal 5 menit) dapat melewati target dengan `remaining=0`; target yang tersisa diranking memakai histori sukses/p95, lalu headroom kuota dan reset sebagai pemecah seri. Jika semua target terfilter, API mengembalikan 429 dengan `Retry-After` maksimal 300 detik. Snapshot stale/unknown atau header kuota khusus vendor tidak memblokir routing; combo sequential, round-robin, dan strict tidak berubah. Ini bukan quota probe atau jaminan billing.
- Cap estimasi bulanan per provider dengan fallback ketika cap tercapai; spend yang tak dapat dihitung membuat provider bercap dilewati. Ini bukan jaminan batas tagihan dan request berjalan dapat overshoot.
- Cooldown transient per provider untuk network error dan HTTP 408/502/503/504, serta cooldown per akun untuk HTTP 401/402/403/429. Frasa quota/rate-limit yang dikenali pada respons 4xx lain yang belum memiliki aturan cooldown berbasis status (termasuk HTTP 413 `rate_limit_exceeded`) juga menandai akun terkait dan memungkinkan fallback; client error lain tetap mengikuti perilaku biasa. Backoff eksponensial dibatasi dan `Retry-After` upstream digunakan pada cooldown berbasis status bila valid.
- Subset cooldown model-scoped: hanya provider ID `nvidia` dengan body error yang memuat `degraded` (case-insensitive) mengunci pasangan akun+alias model itu selama 15 menit pada Chat Completions, embeddings, serta target panel/judge Fusion; akun lain untuk alias sama tetap bisa dicoba (termasuk sebelum Fusion beralih ke jawaban panel), dan model lain tidak ikut terkunci. Sukses membersihkan lock untuk alias yang berhasil saja. Lock bersifat in-memory (hilang saat restart), kedaluwarsa dibersihkan saat dipakai, dibatasi 4.096 entri dengan eviksi expiry paling dekat, dan dibersihkan ketika akun diganti/dihapus atau provider dihapus. Ini adaptasi terbatas dari [aturan error 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/config/errorConfig.js) dan [fallback akun](https://raw.githubusercontent.com/decolua/9router/master/open-sse/services/accountFallback.js), bukan parity penuh.
- Dashboard pengelolaan provider, pengujian koneksi lewat `GET /models`, discovery `/models` OpenAI-compatible dengan import alias (respons dibatasi 1 MiB, redirect dinonaktifkan, dan detail error upstream tidak diteruskan), API key per-client dengan hash-only storage, exact model allowlist, serta rolling RPM caps opsional untuk inference, pengaturan fallback, request log yang mengelompokkan percobaan failover berdasarkan satu ID request (provider, akun, model upstream, urutan, status, dan kategori kegagalan) serta ekspor CSV sesuai filter, ringkasan kuota/cooldown dari header generik yang dipakai routing dan metrik batas/reset request/token OpenAI serta Anthropic yang hanya observasional—termasuk OpenAI project tokens dan Anthropic input/output, priority tiers, serta workspace ID—dengan snapshot provider dan akun terpisah, Alerts lokal untuk sinyal kuota/cooldown, estimasi budget, dan lonjakan biaya harian, pengiriman webhook manual untuk metadata alert, serta analytics SQLite persisten per model/provider/hari. Request log mencakup 200 request terbaru tanpa memotong percobaan dari trace yang sama. Log dan ekspor hanya memuat metadata—bukan isi prompt/response, header autentikasi, token, atau kredensial. Tarif USD per model dapat dikelola dari dashboard/API; estimasi biaya hanya tersedia jika rate dan kedua hitungan token tersedia. Statistik menghitung setiap percobaan upstream; token streaming maupun non-streaming hanya dihitung jika upstream melaporkan usage.
- Halaman **Client Setup** menyiapkan endpoint `/v1`, memilih model aktif, lalu menghasilkan contoh cURL atau OpenAI Python SDK untuk Chat Completions. Key tidak disisipkan: cURL memakai placeholder, sementara Python membaca `D_ROUTER_API_KEY` dari environment. Ini belum mengonfigurasi aplikasi CLI/vendor secara otomatis.
- **Request playground** mengirim satu request Chat Completions melalui route aktif, dengan pesan user, system instruction opsional, dan client API key opsional. Key dihapus dari form saat request dimulai dan tidak disimpan; playground menampilkan status HTTP, latency, token usage yang dilaporkan, serta response/error. Mengirim request dapat memakai kuota atau menimbulkan biaya upstream; isi request/response tidak disimpan di request log.
- **Latency Insights** membandingkan p50/p95 dan success rate per provider/model dari attempt upstream yang tersimpan; tidak melakukan probe atau panggilan provider.
- Streaming passthrough untuk OpenAI-compatible, plus translasi SSE dasar dua arah untuk teks dan function/tool calls. Request OpenAI→Anthropic menggabungkan pesan user/assistant berurutan menjadi urutan content block yang valid, sambil mempertahankan `tool_use` dan `tool_result` sebagai batas turn. Tool-call ID dinormalisasi secara deterministik ke format Anthropic dan hasil yang cocok di-remap; `tool_result` kosong hanya ditambahkan untuk call ber-ID yang kehilangan hasil saat riwayat berlanjut, sedangkan argumen function dinormalisasi menjadi object JSON.
- Untuk request Chat `stream:false`, bila provider OpenAI-compatible tetap membalas `text/event-stream`, D-router mengagregasikannya menjadi JSON non-streaming dengan batas 16 MiB (atau batas route yang lebih ketat), termasuk teks, reasoning, tool-call fragments, dan usage. Jalur ini tidak mencakup provider berformat Anthropic.
- Cleanup tool-result opt-in (mati secara default) untuk string teks hasil tool minimal 1 KiB: OpenAI `role: "tool"` dan Anthropic `tool_result` setelah translasi request. Adaptor Anthropic yang sudah ada meratakan blok teks menjadi string sebelum tahap ini. Hanya run baris kosong persis (LF/CRLF) dipadatkan menjadi paling banyak satu baris kosong; baris berisi spasi, pesan non-tool, dan konten non-string OpenAI tidak dikompaksi. Dukungan konten tool nonteks/mixed Anthropic tidak ditambahkan. Hasil tool yang ditandai error atau memakai marker status yang tak dikenal dipertahankan mentah tanpa kompaksi; pada translasi Anthropic, penanda error dibawa secara internal lalu dibuang sebelum request dikirim ke provider. Jika cleanup aktif secara global, client dapat mengirim `X-D-Router-Tool-Cleanup: off` pada Chat Completions, Responses, Anthropic Messages, atau legacy Text Completions untuk melewatinya pada request itu saja; nilai `off` tidak peka huruf besar/kecil. Header ini tidak dapat menyalakan cleanup ketika toggle global mati dan tidak memengaruhi embeddings. Log mencatat jumlah hasil yang berubah serta byte UTF-8 sebelum/sesudah dan byte yang dihapus; angka byte bukan ukuran token atau jaminan penghematan token.
- Output Cursor Glob dengan header `Result of search in '…' (total N files):` dapat dikelompokkan per direktori setelah seluruh daftar tervalidasi; maksimal 10 nama per direktori dan 20 direktori, sisanya dihitung. Format tidak lengkap/malformed tetap raw. Filter hanya berjalan dengan kedua toggle cleanup aktif.
- Filter command-aware opt-in tambahan yang sangat terbatas: `cargo test` hanya menghilangkan baris tes yang lulus jika ada ringkasan sukses; `cargo build/check` hanya menggabungkan run progres berturut-turut `Compiling`, `Checking`, `Downloading`/`Downloaded`, atau `Fetching` (minimal dua baris), sementara konten non-progres termasuk warning/error tidak dipotong atau diringkas; output CRLF dibiarkan utuh. `pytest` hanya membuang output sebelum heading standar `FAILURES`/`ERRORS`, menghapus escape ANSI CSI, lalu mempertahankan seluruh bagian kegagalan dan output sesudahnya; `go test -json` langsung dengan kedua toggle aktif merangkum event tes untuk hasil 1 KiB–10 MiB dan menjaga output lengkap untuk tes gagal, error build, dan kegagalan paket; input malformed/tidak dikenal atau di atas 10 MiB tetap raw; `git status` hanya menghapus petunjuk bawaan pada status panjang yang dikenali; `git log` hanya menghapus indentasi tampilan empat spasi dari isi pesan pada log default; `git diff` hanya mengganti konteks unchanged yang tervalidasi pada unified diff standar dengan penanda jumlah baris, sambil mempertahankan header, penambahan, dan penghapusan. `grep -nH` mengelompokkan hasil bernomor yang tervalidasi (maksimal 10 kecocokan per berkas); `find` mengelompokkan path (maksimal 10 basename per direktori dan 20 direktori); `tree` hanya menghapus ringkasan jumlah direktori/file standar di bagian akhir. `ls -l` tanpa operand path merangkum listing panjang tervalidasi dengan tetap mempertahankan jenis entri, nama, ukuran, dan teks target symlink, tetapi menghapus permission, owner, jumlah hard link, serta waktu modifikasi; maksimal 20.000 entri, dan `.`/`..` diabaikan. Untuk pytest, hanya perintah langsung yang dikenali; tanpa heading kegagalan atau pada command berantai, output tetap mentah. Filter lain juga melewatkan format tak dikenal/malformed, tipe file khusus, line ending campuran, dan hasil yang tidak lebih pendek. Semua hasil berukuran minimal 1 KiB dan kedua toggle harus aktif. Ini subset terbatas, bukan dukungan RTK umum atau klaim dukungan 100+ command.
- Filter deduplikasi log opt-in untuk command langsung `journalctl`, `docker logs`, `podman logs`, `docker-compose logs`, dan `kubectl logs`: pada hasil 1 KiB–10 MiB, run baris identik berurutan diganti marker jumlah duplikat dan run baris kosong/berisi spasi dipadatkan menjadi satu. Baris berulang yang tidak berurutan dipertahankan; LF atau CRLF konsisten didukung, sedangkan input di atas 10 MiB, line ending campuran/bare CR, dan hasil yang tidak lebih pendek tetap raw. Kedua toggle cleanup harus aktif.
- Tidak menyimpan isi prompt/response dalam log.

## Roadmap pengembangan

[Roadmap 100+ fitur](docs/roadmap-100-features.md) mencatat 121 ID backlog (`f001`–`f121`) pada fase P1–P3 (15/54/52); 31 ID telah memiliki implementasi native D-router terverifikasi, termasuk subset terbatas. Jumlah itu bukan klaim bahwa 100+ fitur native sudah selesai. Label `implemented (upstream 9Router)` hanya menjelaskan bukti di proyek sumber; status implementasi D-router ditandai terpisah per entri.

### Integritas tool-call OpenAI→Anthropic

Saat menerjemahkan riwayat, D-router menyaring atau membuat ID `tool_use` unik yang kompatibel dengan Anthropic, menghubungkan hasil melalui ID mentah atau bentuk tersanitasi yang tidak ambigu, dan menolak hasil orphan/ambigu. Argumen fungsi dijaga sebagai JSON object (`{}` untuk JSON malformed atau non-object). Hasil tool yang berurutan dikirim sebagai satu user turn; hasil asli mempertahankan urutannya, lalu placeholder kosong ditambahkan hanya untuk call tanpa hasil bila masih ada pesan berikutnya. Perilaku translasi ini diuji offline; belum ada request Anthropic live yang menguji jalur OpenAI→Anthropic. Detail dan batasan ada pada entri f119 di [roadmap](docs/roadmap-100-features.md).

### Deteksi output tanpa metadata perintah

Jika cleanup tool-output dan filter command-aware sama-sama aktif, hasil tool ≥1 KiB tanpa metadata assistant tool-call yang cocok boleh dikenali dari prefix maksimal 1 KiB, selama seluruh hasil tidak lebih dari 10 MiB. Signature terbatas mencakup `cargo test`, `cargo build/check`, `pytest`, `go test -json`, `git status`, `git log`, `git diff`, `grep -nH`, `tree`, `ls -l`, dan header Cursor Glob search-list. Bentuk `git log`, `git diff`, atau `grep` yang hanya ditebak dari output dibiarkan raw karena filter itu dapat membuang konteks; filter tetap berjalan bila metadata tool-call mengidentifikasi command yang didukung secara eksplisit. Kandidat autodeteksi lainnya harus lolos validator penuh dan hanya diganti bila hasilnya lebih kecil. Output tak dikenal tetap tidak mendapat filter command-aware, walau cleanup baris kosong dasar masih dapat berlaku; kandidat terdeteksi yang malformed atau tidak menyusut dipertahankan utuh. Karena Cursor Glob bukan command shell, header search-list ini tetap dapat dikenali meskipun metadata tool-call ada, tetapi parser hanya menerima daftar path lengkap dengan hitungan yang cocok. Ini subset lokal opt-in yang terinspirasi [RTK auto-detection 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/autodetect.js), bukan dukungan RTK umum.

### Pemangkasan output file bernomor (eksplisit)

Dengan kedua toggle cleanup aktif, perintah langsung `nl -ba` atau `nl --body-numbering=a` dapat merangkum output besar yang seluruh barisnya bernomor berurutan: D-router menjaga 120 baris pertama, 60 terakhir, dan mencantumkan jumlah baris yang dilewati. Karena pemangkasan ini lossy, ia tidak pernah dipicu oleh autodeteksi output atau tool baca file; format ambigu dan output di luar batas tetap utuh. Rinciannya ada di [catatan referensi](docs/reference-notes.md#batas-pemangkasan-output-bernomor).

### Perlindungan hasil tool pembaca file

Saat cleanup tool-output aktif, hasil `read`, `read_file`, `readfile`, `read_file_v2`, `view`, dan `view_file` (nama tidak peka huruf besar/kecil) dilewati sepenuhnya bila nama `assistant.tool_calls[].function.name` cocok dengan hasil `tool_call_id`. Byte konten dipertahankan persis, termasuk whitespace dan baris kosong, agar konteks file yang dipakai untuk edit berbasis `old_string` tidak berubah. Nama tool lain tetap mengikuti aturan cleanup biasa.

## Belum ada

- Integrasi OAuth/device-login dan refresh-token khusus vendor, quota probe, penerapan semantik kuota vendor ke keputusan routing/cooldown (header reset vendor yang dikenali hanya ditampilkan), cooldown yang sadar kuota/vendor (cooldown transient generik sudah ada), capability-aware smart routing dan quota-aware routing di luar subset provider-generic pada combo Smart, combo fusion, live price-list sync, dan cloud sync.
- Event streaming media/non-teks, blok konten vendor khusus, dan ekstensi event provider belum dinormalisasi. Tool call tidak dapat diwakili oleh Legacy Text Completions dan menjadi error SSE pada endpoint itu. Untuk streaming Chat Completions OpenAI ke Anthropic, usage chunk yang diteruskan ke client hanya disertakan bila `stream_options.include_usage=true`; endpoint Legacy Text Completions meminta usage secara internal. Bila upstream tidak mengirim usage, analytics tidak dapat menghitung token.
- Dukungan RTK command-aware yang luas (saat ini hanya filter terbatas untuk `cargo test`, `cargo build/check`, `pytest`, `go test -json`, `git status`, `git log`, `git diff`, `grep -nH`, `find`, `tree`, `ls -l`, Cursor Glob search-list, `journalctl`, `docker logs`, `podman logs`, `docker-compose logs`, `kubectl logs`, serta pemangkasan eksplisit `nl -ba`), Headroom, Caveman/Ponytail, Responses statefulness/multimodal penuh, audio/video inference, built-in Responses web search, dan executor vendor khusus. Search bridge, URL fetch, dan media/MCP validators di atas bukan provider inference atau tool execution.
- Riwayat analytics tersimpan di SQLite lokal; konfigurasi provider tetap JSON. Enkripsi secret-at-rest belum tersedia.

Desain internal v0.1 menjaga provider dan model mapping sebagai record terpisah supaya registry, executor khusus, quota plugin, dan penyimpanan konfigurasi terstruktur bisa ditambahkan tanpa mengubah endpoint client.

## Pengujian

Perintah berikut hanya untuk pengembang yang memeriksa source code; pengguna binary release tidak perlu memasang Cargo.

```bash
cargo fmt --check
cargo test
cargo clippy --all-targets -- -D warnings
node --test web/quota-dashboard.test.cjs
node --test web/alerts-dashboard.test.cjs
node --test web/request-log.test.cjs
node --test web/budget-dashboard.test.cjs
node --test web/client-setup.test.cjs
node --test web/request-playground.test.cjs
node --test web/latency-dashboard.test.cjs
node --test web/model-catalog.test.cjs
node --test web/navigation.test.cjs
```

## Referensi

D-router dibuat dari awal dengan mengambil inspirasi kemampuan gateway yang didokumentasikan oleh [9Router](https://github.com/decolua/9router). Implementasi ini bukan salinan source code 9Router dan belum menyediakan seluruh fiturnya.

### Rincian usage upstream

Mulai v0.1.5, D-router menyimpan `cached_input_tokens`, `cache_creation_input_tokens`, dan `reasoning_output_tokens` dari usage OpenAI Chat/Responses serta Anthropic Messages, termasuk event SSE. Alias counter yang bersamaan tidak dijumlahkan; nilai pertama yang valid dipakai. Kolom SQLite baru nullable: nilai nol eksplisit tetap nol, sedangkan field yang tidak dilaporkan tetap `null` dan tidak diisi dengan tebakan. Migrasi membuat backup SQLite sebelum mengubah skema; catatan lama tidak direkonstruksi. `/api/logs`, analytics dashboard, dan CSV menampilkan rincian tersebut serta jumlah attempt yang melaporkan masing-masing counter. Parser dan tujuannya terinspirasi dari [9Router’s usage fix](https://raw.githubusercontent.com/decolua/9router/master/CHANGELOG.md) dan [quota tracking guide](https://raw.githubusercontent.com/decolua/9router/master/gitbook/content/en/features/quota-tracking.md), tetapi implementasi D-router ditulis ulang dalam Rust.

Rincian cache/reasoning ini bersifat observasional. Estimasi biaya tetap menggunakan tarif input/output yang disimpan; tarif diskon cache, cache creation, atau reasoning khusus tidak diterapkan.
