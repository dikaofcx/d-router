# Catatan referensi: 9Router

D-router dibangun dari awal. Catatan ini merangkum area produk yang dibandingkan; tidak menyatakan adanya kesetaraan fitur.

## Fitur yang terlihat pada acuan

README 9Router menggambarkan gateway lokal OpenAI-compatible, provider/model routing, koneksi multi-account, round-robin dan fallback subscription → cheap → free, translasi OpenAI ↔ Anthropic, refresh token, tracking quota, dashboard, dukungan coding clients, dan RTK untuk merapikan output tool. README juga menawarkan request logging debug yang dapat mencatat request/response, headers, dan payload serta mengekspor log; D-router memilih ekspor CSV metadata dari filter aktif dan tetap tidak menyimpan isi prompt/response. README juga menyebut banyak provider/model serta klaim penghematan token dari RTK; angka tersebut adalah klaim 9Router, bukan hasil ukur D-router.

Skill/API entry resmi 9Router juga mengarahkan pemilik instance untuk mengambil `NINEROUTER_KEY` dari **Dashboard → Keys**. Ini menguatkan bahwa key khusus client adalah kemampuan dashboard yang berguna; D-router menambah halaman **API Keys** lokal dengan secret yang hanya ditampilkan saat dibuat dan hash yang disimpan di config, tanpa mengklaim seluruh model akses 9Router.

Review sumber repository pada commit `1f3117cd4102fa576654301a7d7f7b207361492b` menemukan permukaan yang jauh lebih luas: executor vendor khusus, beberapa format streaming, custom combos/router, quota per provider, account cooldown, tool setup, cloud sync, audio/image/web endpoints, dan beberapa token/prompt savers. Ini alasan D-router v0.1 sengaja dibatasi pada routing HTTP umum, bukan mengaku menyediakan seluruh kapabilitas itu.

## Prioritas implementasi D-router

- **v0.1 tersedia:** Chat Completions OpenAI-compatible, Responses API stateless untuk teks/function tools serta gambar input inline terbatas (non-streaming dan SSE), adapter Anthropic Messages, adapter Legacy Text Completions satu prompt dengan streaming SSE teks (chunk legacy, finish reason, dan usage bila upstream melaporkannya), alias model, discovery model OpenAI-compatible dengan pagination cursor yang dibatasi, multi-lane tier fallback dan rotasi peer, generic OAuth Authorization Code + PKCE serta refresh-token, cooldown transient in-memory dengan bounded backoff/`Retry-After`, dashboard lokal termasuk pengelolaan API key per-client, combo editor dengan strategi sequential/round-robin, analytics usage metadata SQLite per model/provider/hari, filter dan ekspor CSV metadata request log, streaming passthrough OpenAI, translasi SSE dasar dua arah untuk teks/tool calls, cleanup tool-result konservatif opt-in, dan filter command-aware terbatas untuk `cargo test`, `cargo build/check`, `pytest`, `go test -json`, `git status`, `git log`, `git diff`, `grep -nH`, `find`, `tree`, `ls -l`, Cursor Glob search-list, serta log langsung dari `journalctl`, `docker logs`, `podman logs`, `docker-compose logs`, dan `kubectl logs`.
- **Belum tersedia:** OAuth/device login dan refresh logic khusus vendor, provider registry/executor khusus, event streaming media/non-teks atau ekstensi vendor yang belum dinormalisasi, tool-call response pada Legacy Text Completions (dilaporkan sebagai error SSE karena format teks tidak dapat mewakilinya), Responses conversation/stateful chaining, penyimpanan response, reasoning, multimodal selain gambar inline base64 terbatas, built-in tools, dan opsi yang tidak dipetakan, quota probe dan interpretasi kuota/reset atau cooldown spesifik vendor (snapshot header generik tersedia), cakupan RTK command-aware yang luas, smart routing combo, enkripsi secret-at-rest untuk provider/OAuth credential, endpoint audio/media/web, dan cloud sync.

### Client setup

README upstream menyediakan Quick Start untuk memakai URL gateway, API key, dan model pilihan pada coding client, serta daftar tools yang didukung. Upstream capability skill juga mendokumentasikan endpoint `/v1` dan Bearer key. Halaman **Client Setup** D-router menutup gap onboarding dengan contoh generik cURL/OpenAI Python SDK untuk route aktif; ia tidak menulis file lokal atau mengklaim konfigurasi vendor/CLI otomatis.

### Batas cleanup tool-result

Cleanup aktif hanya jika toggle `Tool output cleanup` dinyalakan. Ia memproses pesan OpenAI Chat `role: "tool"` dengan `content` string, serta hasil Anthropic `tool_result` setelah translasi internal. Adaptor Anthropic yang sudah ada meratakan array blok teks dengan pemisah newline; hasil string itulah yang kemudian diperiksa. Ambang minimum adalah 1 KiB UTF-8. Baris kosong berarti baris yang isinya tepat newline (LF atau CRLF); satu run dipertahankan maksimal satu baris kosong. Baris berisi spasi, konten non-string OpenAI, pesan lain, dan teks tanpa run baris kosong berulang tidak dikompaksi. Dukungan konten tool nonteks/mixed Anthropic tidak ditambahkan; perilakunya tetap mengikuti batas adaptor yang sudah ada. Log hanya mencatat jumlah string yang berubah serta byte UTF-8 sebelum/sesudah dan byte yang dihapus; ini bukan pengukuran token atau penghematan token upstream.

### Batas filter grep

Filter grep hanya berjalan bila `Tool output cleanup` dan `Command-aware cleanup` aktif, command meminta nomor baris dan nama berkas (`-nH`/`--line-number --with-filename` atau flag setara yang dikenali), dan setiap baris output cocok dengan format `berkas:baris:isi`. Hasil minimal 1 KiB dikelompokkan per berkas; maksimal 10 kecocokan ditampilkan untuk tiap berkas, dengan jumlah sisanya sebagai penanda. Baris error, format campuran/tidak dikenal, urutan nomor yang tidak naik, akhir baris campuran/tidak lengkap, serta bentuk yang ambigu dengan nama file berisi titik dua dibiarkan persis seperti semula. Ini subset terbatas, bukan dukungan untuk semua bentuk output `grep`/`rg`; metriknya byte teks, bukan token atau klaim penghematan biaya.

### Batas filter find

Filter `find` berjalan hanya bila `Tool output cleanup` dan `Command-aware cleanup` aktif, untuk command yang program pertamanya `find`, dan hasil minimal 1 KiB. Baris path LF atau CRLF yang konsisten dikelompokkan menurut direktori; maksimal 10 basename per direktori dan 20 direktori terurut ditampilkan dengan jumlah file/direktori yang dihilangkan. Backslash pada label direktori dinormalisasi menjadi `/`. Baris kosong, karakter kontrol, baris yang diawali `find:` (format error umum), path berakhiran slash tanpa basename, akhiran baris campuran/tidak lengkap, serta output yang tidak lebih pendek dibiarkan persis seperti semula. Ini subset dari [filter find upstream 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/find.js), memakai cap 10/20 yang didefinisikan di [constants upstream](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/constants.js); filter tree konservatif terpisah kini juga tersedia.

### Batas filter tree

Filter `tree` berjalan hanya dengan kedua toggle cleanup aktif, untuk command yang program utamanya tepat `tree`, dan hasil minimal 1 KiB. Ia hanya menghapus ringkasan terakhir berformat standar (`N directory/directories, M file/files`) serta baris kosong di awal/akhir; semua baris struktur pohon dipertahankan. LF atau CRLF konsisten diterima. Ringkasan tak dikenal atau tidak berada di akhir, baris error `tree:`, line ending campuran, dan output tanpa ringkasan tidak diubah. Ini subset konservatif dari [filter tree upstream 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/tree.js); ukuran byte yang dihapus bukan ukuran token.

### Batas filter ls

Filter `ls` berjalan hanya saat kedua toggle cleanup aktif, untuk `ls` dengan opsi long-format (`-l`/`--long`) dan tanpa operand path, serta output minimal 1 KiB. Parser hanya menerima baris listing standar dengan mode file/direktori/symlink, jumlah link, owner, group, ukuran integer, bulan Inggris, tanggal, dan nama yang dapat dipisahkan dengan aman. Output ringkas mempertahankan jenis entri, nama (termasuk teks target symlink yang dicetak oleh `ls`), serta ukuran dalam B/K/M; direktori ditandai `/`, `.`/`..` diabaikan, dan hitungan ditambahkan. Permission, owner, link count, tanggal, serta header `total` tidak dipertahankan. Batasnya 20.000 entri. Error, tipe khusus (misalnya device), ukuran/tanggal tidak dikenal, nama dengan karakter kontrol atau indentasi ambigu, line ending campuran, output malformed, opsi lain, operand path, dan hasil yang tidak lebih pendek dibiarkan utuh. Ini port sempit berbasis [filter ls upstream 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/ls.js); bukan filter lossless atau dukungan RTK umum. Byte yang dihapus bukan ukuran token.

### Batas filter pytest

Filter `pytest` hanya berjalan bila kedua toggle cleanup aktif, perintah program pertamanya tepat `pytest` (command berantai ditolak), dan output minimal 1 KiB. Sebelum pencarian header, parser menghapus escape ANSI CSI; ia hanya mengenali baris yang setelah trim cocok dengan `=+ FAILURES =+` atau `=+ ERRORS =+`. Jika ditemukan, seluruh teks mulai heading—termasuk stack trace, assertion detail, ringkasan, dan tail—dipertahankan tanpa dipotong; hanya preamble dan trailing newline yang dibuang. Output tanpa heading yang dikenali tetap mentah. Ini subset dari [filter pytest upstream 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/pytest.js), bukan dukungan semua launcher atau format output pytest. Statistik mengukur byte UTF-8, bukan token.

### Batas filter Go test JSON

Filter `go test -json` hanya berjalan dengan kedua toggle cleanup aktif, perintah langsung yang menyertakan `-json` sebelum `-args`/`--`, dan hasil 1 KiB hingga 10 MiB. Parser mengenali event `test2json` standar, BOM UTF-8 awal, dan baris preamble `go: downloading ...`; baris malformed, action yang tidak dikenal, atau JSON stream yang tak tervalidasi membuat hasil yang terdeteksi sebagai filter ini tetap raw. Command berantai atau command tanpa `-json` tidak diklasifikasikan sebagai filter Go ini. Ringkasan mencatat pass/fail/skip, kegagalan paket, dan build failure. Seluruh teks event output untuk tes gagal, build error yang terkait build gagal, dan package-level failure dipertahankan tanpa pemotongan; log tes yang lulus tidak disertakan. Statistik menghitung byte UTF-8, bukan token. Ini subset dari [filter goTest upstream 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/goTest.js).

### Batas filter build output

Filter native ini dibatasi pada command langsung `cargo build`/`cargo check`, hasil minimal 1 KiB, dan kedua toggle cleanup aktif. Ia hanya merangkum run berturut-turut minimal dua baris progres `Compiling`, `Checking`, `Downloading`/`Downloaded`, atau `Fetching`; satu baris progres dan semua baris lain dipertahankan, termasuk warning, error, stack trace, teks tak dikenal, serta ringkasan akhir build. Output CRLF dan opsi `--message-format` dibiarkan tanpa filter build; command berantai tidak diklasifikasikan. Implementasi mengikuti subset progres dari [build-output filter upstream 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/buildOutput.js), tanpa memangkas peringatan npm/yarn atau pip. Statistik tetap mengukur byte UTF-8, bukan token.

Filter command-aware lain juga memerlukan toggle terpisah. `cargo test` tetap hanya membuang baris tes sukses jika ringkasan sukses ada. `git status` hanya membuang petunjuk bawaan Git dari output panjang berbahasa Inggris yang memiliki header dan bagian status yang dikenali. `git log` hanya menghapus indentasi tampilan empat spasi dari baris isi pesan bila struktur commit default (`commit`, `Author`, `Date`) tervalidasi; hash, metadata, dan seluruh teks pesan dipertahankan. `git diff` hanya memproses unified diff teks standar dengan header file/hunk dan jumlah baris hunk yang valid; semua header serta baris tambah/hapus dipertahankan, sedangkan run konteks unchanged diganti penanda jumlah baris yang dihilangkan. Binary/combined diff, hitungan hunk yang malformed, command berantai, kegagalan, output tak dikenal atau format nonstandar tetap mentah. Semua filter hanya berlaku pada hasil string minimal 1 KiB.

### Batas filter duplicate log

Filter deduplikasi hanya berjalan dengan kedua toggle cleanup aktif, untuk command langsung `journalctl`, `docker logs`, `podman logs`, `docker-compose logs`, atau `kubectl logs`, dan hasil 1 KiB–10 MiB. Input di atas 10 MiB tetap raw. Run baris identik yang berurutan diganti marker jumlah baris duplikat; run blank/whitespace-only dipertahankan satu baris, sedangkan pengulangan yang terpisah konten lain tetap utuh. LF dan CRLF konsisten dipertahankan; line ending campuran atau bare CR, command berantai, command lain, dan hasil yang tidak lebih pendek tetap raw. Statistik adalah byte UTF-8, bukan token. Ini subset konservatif dari [filter dedupLog upstream 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/dedupLog.js).

### Batas pemangkasan output bernomor

Filter lossy ini hanya berjalan bila kedua toggle cleanup aktif dan metadata command secara eksplisit menunjukkan `nl -ba` atau `nl --body-numbering=a`; ia tidak ikut autodeteksi output tanpa metadata dan tidak menyentuh tool baca file. Hasil minimal 1 KiB dan maksimal 10 MiB harus memiliki sedikitnya 250 baris bernomor positif yang berurutan, masing-masing memakai pemisah tab atau `|`. Bila lolos, 120 baris awal dan 60 baris akhir dipertahankan dengan marker jumlah baris yang dilewati. Nomor hilang/duplikat, baris tak bernomor, CR/CRLF, hasil pendek/terlalu besar, command lain, dan hasil yang tidak lebih kecil dibiarkan mentah. Ini adaptasi lokal eksplisit dari [filter `readNumbered` 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/readNumbered.js); metrik mengukur byte, bukan token.

### Batas filter Cursor Glob search-list

Dengan kedua toggle cleanup aktif, hasil ≥1 KiB dan ≤10 MiB dapat dikelompokkan bila baris pertama cocok dengan header Cursor Glob `Result of search in '…' (total N files):` dan setiap baris berikutnya tepat berupa `- path`; jumlah path harus sama dengan N. Baris kosong internal, path malformed, jumlah tak cocok, CR/CRLF, serta hasil yang tidak lebih pendek tetap raw. Direktori diurutkan; maksimal 10 nama per direktori dan 20 direktori ditampilkan, dengan hitungan file/direktori yang dihilangkan. Karena Cursor Glob bukan command shell, signature header khusus ini tetap dapat diproses saat tool-call metadata hadir; signature lain tetap mematuhi aturan tidak mengautodeteksi ketika metadata call yang tidak didukung ada. Ini port native Rust konservatif dari [filter `searchList` 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/searchList.js) dan detector [RTK upstream](https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/autodetect.js); output path yang dipangkas bersifat lossy dan statistik mengukur byte, bukan token.

### Gambar inline dan URL: batas implementasi dan sumber

Issue upstream 9Router [#425](https://github.com/decolua/9router/issues/425) dan [#4765](https://github.com/decolua/9router/issues/4765) mendokumentasikan kasus gambar OpenAI `image_url` yang tidak sampai ke model Claude/Antigravity; issue #4765 mencatat kegagalan diam-diam pada blok gambar di jalur converter. Sumber [image adapter 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/translator/concerns/image.js) dan [remote prefetch 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/translator/concerns/prefetch.js) menunjukkan konversi URL/data-URI ke base64, batas ukuran, timeout, signature image, DNS resolution, koneksi pinned, serta redirect manual. D-router mengambil kebutuhan translasi tersebut, tetapi menjalankan fetch lewat `network::prepare_public_client`: hanya HTTPS port 443, semua DNS answer harus public dan koneksi dipin ke hasil validasi, loopback/private IP ditolak, redirect/proxy dimatikan, fetch dibatasi 8 detik, body di-stream dengan cap 1 MiB, serta `Content-Type` harus cocok dengan magic signature JPEG/PNG/GIF/WebP. Maksimal 8 gambar per request. Sumber atau respons yang gagal validasi ditolak sebelum routing; tidak ada URL eksternal yang diteruskan ke provider. URL/file ID non-HTTPS, SVG, PDF, audio/video, dan output gambar tetap di luar cakupan. Format Anthropic base64 dan daftar MIME tersebut mengikuti [dokumentasi resmi Vision Anthropic](https://platform.claude.com/docs/en/build-with-claude/vision). Routing capability `images` tetap deklaratif dan tidak menyatakan model provider sudah diprobe.

## Sumber primer

- README / fitur dan quick start: https://github.com/decolua/9router
- Architecture overview: https://raw.githubusercontent.com/decolua/9router/master/docs/ARCHITECTURE.md
- Responses route and adapters: https://raw.githubusercontent.com/decolua/9router/master/src/app/api/v1/responses/route.js ; https://raw.githubusercontent.com/decolua/9router/master/open-sse/translator/request/openai-responses.js ; https://raw.githubusercontent.com/decolua/9router/master/open-sse/translator/response/openai-responses.js
- Capability/API skill, termasuk petunjuk Dashboard → Keys dan `NINEROUTER_KEY`: https://raw.githubusercontent.com/decolua/9router/master/skills/9router/SKILL.md
- Smart routing: https://raw.githubusercontent.com/decolua/9router/master/gitbook/content/en/features/smart-routing.md
- Combos: https://raw.githubusercontent.com/decolua/9router/master/gitbook/content/en/features/combos.md
- Quota tracking: https://raw.githubusercontent.com/decolua/9router/master/gitbook/content/en/features/quota-tracking.md
- Changelog: https://raw.githubusercontent.com/decolua/9router/master/CHANGELOG.md
- Provider registry: https://github.com/decolua/9router/tree/master/open-sse/providers
- Executor index: https://github.com/decolua/9router/blob/master/open-sse/executors/index.js
- Translation tree: https://github.com/decolua/9router/tree/master/open-sse/translator
- Account fallback: https://github.com/decolua/9router/blob/master/open-sse/services/accountFallback.js
- RTK implementation: https://github.com/decolua/9router/tree/master/open-sse/rtk
- Pytest filter source: https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/pytest.js
- Go test JSON filter source: https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/goTest.js
- Cursor Glob search-list compaction: https://raw.githubusercontent.com/decolua/9router/master/open-sse/rtk/filters/searchList.js


## Cost spike alerts

Dokumentasi [quota tracking 9Router](https://github.com/decolua/9router/blob/master/gitbook/content/en/features/quota-tracking.md) menyebut anomaly detection untuk memberi peringatan saat biaya harian melewati 2× rata-rata. D-router menambahkan alert estimasi lokal yang serupa: default 2×, dapat diatur ke 3×/5× atau dimatikan, dan hanya aktif jika estimasi hari ini serta sedikitnya tiga hari penggunaan sebelumnya dalam enam hari UTC terakhir lengkap. Hari tanpa request tidak masuk baseline; data biaya yang tidak lengkap menekan alert. Ini peringatan estimasi, bukan invoice atau pengubah routing.

## Cost & Budget

Issue [9Router #3138](https://github.com/decolua/9router/issues/3138) meminta dashboard biaya real-time dan menyebut biaya pada riwayat penggunaan sebagai post-facto; ini adalah feature request terbuka, bukan bukti bahwa 9Router sudah menyediakan halaman budget. D-router memiliki monitor global yang tetap visual, dan menambahkan cap bulanan per-provider yang melewati lane untuk request baru ketika estimasi mencapai batas.

README resmi 9Router menyatakan “Set spending limits per provider in dashboard, and 9Router respects them” ([sumber](https://github.com/decolua/9router)). Cap D-router menggunakan harga yang dimasukkan pengguna dan usage token lengkap yang tercatat untuk semua model provider sejak awal bulan UTC. Bila semua lane cocok mencapai cap, gateway mengembalikan HTTP 429; bila spend tidak diketahui dan tidak tersedia fallback lain, responsnya HTTP 503. Request berjalan dapat membuat estimasi melewati cap, jadi ini bukan batas tagihan.

## Cache discovery model provider

Entri riset f010 menaut ke [schema provider 9Router](https://raw.githubusercontent.com/decolua/9router/master/open-sse/providers/schema.js), tetapi file itu sendiri menyebut resolver sebagai skeleton yang belum terhubung ke runtime. Karena itu, implementasi di bawah adalah fitur native D-router yang terinspirasi dari kontrak skema, bukan klaim port cache runtime 9Router.

D-router menyimpan hasil `/models` yang sukses dan lengkap di memori selama paling lama 60 detik, dengan batas 256 entri. Kunci cache menggabungkan ID provider, base URL, ID akun, dan fingerprint SHA-256 dari credential efektif; nilai token mentah tidak disimpan di cache. Hasil error atau paginasi tidak lengkap tidak pernah disimpan, dan tidak ada stale fallback. Endpoint discovery mengembalikan `cached` serta `cache_ttl_seconds`; `?refresh=true` melewati cache. Tombol Discover dashboard selalu meminta refresh agar daftar yang ditampilkan mencerminkan keadaan provider saat itu. Cache hilang saat proses restart.
