# Catatan referensi: 9Router

D-router dibangun dari awal. Catatan ini merangkum area produk yang dibandingkan; tidak menyatakan adanya kesetaraan fitur.

## Fitur yang terlihat pada acuan

README 9Router menggambarkan gateway lokal OpenAI-compatible, provider/model routing, koneksi multi-account, round-robin dan fallback subscription → cheap → free, translasi OpenAI ↔ Anthropic, refresh token, tracking quota, dashboard, dukungan coding clients, dan RTK untuk merapikan output tool. README juga menawarkan request logging debug yang dapat mencatat request/response, headers, dan payload serta mengekspor log; D-router memilih ekspor CSV metadata dari filter aktif dan tetap tidak menyimpan isi prompt/response. README juga menyebut banyak provider/model serta klaim penghematan token dari RTK; angka tersebut adalah klaim 9Router, bukan hasil ukur D-router.

Skill/API entry resmi 9Router juga mengarahkan pemilik instance untuk mengambil `NINEROUTER_KEY` dari **Dashboard → Keys**. Ini menguatkan bahwa key khusus client adalah kemampuan dashboard yang berguna; D-router menambah halaman **API Keys** lokal dengan secret yang hanya ditampilkan saat dibuat dan hash yang disimpan di config, tanpa mengklaim seluruh model akses 9Router.

Review sumber repository pada commit `1f3117cd4102fa576654301a7d7f7b207361492b` menemukan permukaan yang jauh lebih luas: executor vendor khusus, beberapa format streaming, custom combos/router, quota per provider, account cooldown, tool setup, cloud sync, audio/image/web endpoints, dan beberapa token/prompt savers. Ini alasan D-router v0.1 sengaja dibatasi pada routing HTTP umum, bukan mengaku menyediakan seluruh kapabilitas itu.

## Prioritas implementasi D-router

- **v0.1 tersedia:** Chat Completions OpenAI-compatible, alias model, adapter Anthropic Messages, multi-lane tier fallback dan rotasi peer, generic OAuth Authorization Code + PKCE serta refresh-token, cooldown transient in-memory dengan bounded backoff/`Retry-After`, dashboard lokal termasuk pengelolaan API key per-client, combo editor dengan strategi sequential/round-robin, analytics usage metadata SQLite per model/provider/hari, filter dan ekspor CSV metadata request log, streaming passthrough OpenAI dengan keepalive SSE dan fallback sebelum byte pertama, translasi SSE dasar dua arah untuk teks/tool calls, estimasi token lokal pada `POST /v1/messages/count_tokens`, RTK tool-output compression aktif secara default, filter command-aware dan auto-deteksi untuk `cargo test`, `cargo build`/`check`/`clippy`, `pytest`, `go test`, `find`/`ls`, serta `git status`/`log`/`diff`, ditambah injeksi prompt Caveman/Ponytail dan proxy Headroom opsional.
- **Belum tersedia:** OAuth/device login dan refresh logic khusus vendor, provider registry/executor khusus, event streaming media/non-teks atau ekstensi vendor yang belum dinormalisasi, quota probe dan interpretasi kuota/reset atau cooldown spesifik vendor (snapshot header generik tersedia), cakupan RTK penuh seperti acuan, smart routing combo, enkripsi secret-at-rest untuk provider/OAuth credential, endpoint Responses/audio/media/web, dan cloud sync.

### Model naming dan direct targeting

README 9Router memakai nama model ber-prefix seperti `kr/claude-sonnet-4.5` pada contoh setup client. D-router menambahkan bentuk generik `selector-provider/alias`: selector adalah slug nama provider (huruf kecil, run non-alfanumerik menjadi satu `-`, fallback ke id provider bila nama tidak punya karakter ASCII alfanumerik) atau id provider, dan bagian setelah `/` pertama adalah alias yang tersimpan. Alias persis dievaluasi lebih dulu agar alias lama yang mengandung `/` tidak berubah arti; combo juga tetap dicocokkan berdasarkan nama persis sebelum aturan ini. Prefix hanya membatasi daftar kandidat, bukan mematikan keamanan: provider nonaktif, cooldown, cap anggaran, dan urutan tier/prioritas tetap diterapkan, dan `GET /v1/models` mencantumkan kedua bentuk. Untuk pencatatan, `RouteCandidates` membawa `resolved_model`: request ber-prefix direkam dengan alias tersimpan, sehingga join `usage_events.model` ke `model_prices.model`, breakdown analytics per model, dan cap anggaran provider tetap memakai tarif/alias yang sama seperti request tanpa prefix; nama combo tetap dipakai apa adanya. Model yang tak dikenal tidak diubah. Ini bukan registry vendor, jadi kode pendek seperti `kr` belum dipetakan otomatis ke provider apa pun.

### Provider preset: Vercel AI Gateway

Gateway ini kompatibel dengan OpenAI Chat Completions dan Anthropic Messages di host yang sama, `https://ai-gateway.vercel.sh`, sehingga tidak perlu adapter wire baru: base URL `https://ai-gateway.vercel.sh/v1` dipakai untuk kedua format karena D-router menambahkan `/chat/completions` atau `/messages`. Yang benar-benar berbeda adalah ID model `provider/model`. D-router sudah menyelesaikannya lewat aturan "alias persis menang": mapping `anthropic/claude-sonnet-4.5` dicocokkan sebelum nama dibaca sebagai `selector/alias`, jadi ID gateway tidak salah diarahkan ke provider bernama `anthropic`. Discovery `/models` juga mengimpor ID tersebut apa adanya, dengan alias awal sama dengan ID. Karena itu pekerjaan yang tersisa hanya penemuan setup: preset dashboard mengisi nama, base URL, dan format; dokumentasi menjelaskan pemetaan alias dan pilihan format Anthropic. Tidak ada endpoint backend baru, tidak ada kredensial yang dikirim ke dashboard, dan preset tidak mengubah tier, prioritas, atau model yang sudah ada.

### Client setup

README upstream menyediakan Quick Start untuk memakai URL gateway, API key, dan model pilihan pada coding client, serta daftar tools yang didukung. Upstream capability skill juga mendokumentasikan endpoint `/v1` dan Bearer key. Halaman **Client Setup** D-router menutup gap onboarding dengan contoh generik cURL/OpenAI Python SDK untuk route aktif; ia tidak menulis file lokal atau mengklaim konfigurasi vendor/CLI otomatis.

### Count token lokal (Anthropic)

Claude Code dan client Anthropic lain memanggil `POST /v1/messages/count_tokens` sebelum mengirim request. Tanpa endpoint ini client menerima 404. D-router menjawab dengan `{"input_tokens": n}` dari estimasi lokal dan tidak melakukan routing sama sekali: provider tidak perlu ada, upstream tidak dipanggil, kuota tidak terpakai, dan tidak ada usage event yang dicatat. Endpoint tetap memakai autentikasi `/v1` yang sama (API key client bila diaktifkan), dan nama model tidak harus terdaftar karena angka tetap bisa dihitung untuk model yang belum dikonfigurasi.

Aturan estimasinya konservatif dan deterministik: sekitar empat karakter ASCII per token (dibulatkan ke atas), satu token per karakter non-ASCII, plus 3 token overhead request, 4 per pesan, dan 8 per tool. Teks dihitung dari `system` (string atau blok), `content` pesan (string atau blok), termasuk `tool_use.input`, `tool_result.content`, serta `name`/`description`/`input_schema` tiap tool. `image` dan `document` dihitung tetap 1.000 token tanpa membaca payload base64, `redacted_thinking` dihitung 0 karena isinya memang tidak terbaca model, dan blok tak dikenal dihitung dari JSON-nya. Body tanpa `messages` yang berbentuk array ditolak dengan 400 `messages: Field required`; `messages: []` diterima dan tetap menghasilkan estimasi dari system/tools.

Batas yang perlu diketahui: ini bukan tokenizer provider, jadi angkanya bisa berbeda dari hitungan resmi Anthropic untuk input yang sama dan tidak boleh dipakai sebagai dasar penagihan. Hanya `input_tokens` yang dikembalikan (sesuai endpoint), `tool_choice` dan `metadata` tidak dihitung, dan tidak ada proxy ke endpoint `count_tokens` upstream maupun pembacaan header `anthropic-beta`. Semua batas ini disengaja agar endpoint tidak menambah ketergantungan jaringan atau biaya.

### Token savers: RTK, Caveman, Ponytail, Headroom

README 9Router menonjolkan RTK sebagai pembersih output tool, dan menyebut token saver lain di repository (`open-sse/rtk`). D-router menambahkan versi kecil yang deterministik: RTK aktif secara default dan dapat dimatikan dari dashboard; filter command-aware hanya berjalan selama RTK aktif. Semua batas berikut disengaja: hanya hasil tool string minimal 1 KiB yang diproses, filter yang gagal validasi atau membuat output lebih besar tidak diterapkan, dan output yang gagal/warning tetap mentah. Deteksi isi dipakai ketika command tidak dikenali, dengan urutan build → pytest → go test → pelipatan baris berulang. Angka byte di log adalah UTF-8, bukan klaim penghematan token.

Caveman dan Ponytail (`off`/`lite`/`full`/`ultra`) adalah instruksi system tambahan, bukan pemanggilan model atau penghitung token. Instruksi ditambahkan ke pesan system yang ada tanpa menghapusnya dan tidak diduplikasi. Headroom bersifat opsional, dipanggil hanya jika URL diatur, dan fail-open: timeout, status non-2xx, redirect, respons >8 MiB, JSON tidak valid, atau bentuk tanpa `messages` membuat request asli diteruskan. URL remote wajib HTTPS dan tidak boleh memuat kredensial/query/fragment. Header `X-9Router-Token-Saver: off` melewati seluruh mekanisme ini untuk satu request, dan header tersebut tidak diteruskan ke provider.

## Keandalan streaming

Client coding sering memutus koneksi yang terlihat diam. D-router menambahkan dua pengaman pada respons `stream: true`, keduanya tanpa mengubah event yang diteruskan. Pertama, lane baru dianggap berhasil setelah byte pertama tiba: timeout 30 detik, stream yang tertutup tanpa data, atau error transport sebelum byte pertama dicatat sebagai kegagalan (`stream_idle_timeout`/`stream_closed`/`stream_error`), memicu cooldown provider dan fallback ke lane berikutnya. Sebelum perubahan ini, provider yang menjawab 200 SSE lalu diam sudah terlanjur dicatat sukses dan client menunggu tanpa batas. Kedua, ketika stream sudah berjalan tetapi berhenti menghasilkan data, gateway menyisipkan komentar SSE `: ping` setiap 15 detik; komentar diabaikan parser OpenAI/Anthropic sehingga tidak muncul sebagai delta. Keepalive dibungkus di lapisan paling luar, jadi ia berjalan untuk passthrough maupun hasil translasi, dan tidak pernah masuk ke parser translasi. Setelah byte pertama diterima, tidak ada failover lagi karena output parsial tidak bisa diputar ulang. Nilai 30 detik dan 15 detik adalah konstanta internal (bukan setting dashboard), dan test memakai versi yang dipercepat agar suite tetap cepat.

## Batas cleanup tool-result

RTK aktif secara default; toggle `RTK tool-output compression` hanya mematikannya, dan pilihannya disimpan di config. Ia memproses pesan OpenAI Chat `role: "tool"` dengan `content` string, serta hasil Anthropic `tool_result` setelah translasi internal. Adaptor Anthropic yang sudah ada meratakan array blok teks dengan pemisah newline; hasil string itulah yang kemudian diperiksa. Ambang minimum adalah 1 KiB UTF-8. Baris kosong berarti baris yang isinya tepat newline (LF atau CRLF); satu run dipertahankan maksimal satu baris kosong. Baris berisi spasi, konten non-string OpenAI, pesan lain, dan teks tanpa run baris kosong berulang tidak dikompaksi. Dukungan konten tool nonteks/mixed Anthropic tidak ditambahkan; perilakunya tetap mengikuti batas adaptor yang sudah ada. Log hanya mencatat jumlah string yang berubah serta byte UTF-8 sebelum/sesudah dan byte yang dihapus; ini bukan pengukuran token atau penghematan token upstream.

Filter command-aware juga memerlukan toggle terpisah (aktif secara default) dan hanya menerima command tool yang cocok secara persis; output yang tidak cocok disaring lewat deteksi isi. `cargo test` tetap hanya membuang baris tes sukses jika ringkasan sukses ada. `git status` hanya membuang petunjuk bawaan Git dari output panjang berbahasa Inggris yang memiliki header dan bagian status yang dikenali. `git log` hanya menghapus indentasi tampilan empat spasi dari baris isi pesan bila struktur commit default (`commit`, `Author`, `Date`) tervalidasi; hash, metadata, dan seluruh teks pesan dipertahankan. `git diff` hanya memproses unified diff teks standar dengan header file/hunk dan jumlah baris hunk yang valid; semua header serta baris tambah/hapus dipertahankan, sedangkan run konteks unchanged diganti penanda jumlah baris yang dihilangkan. Binary/combined diff, hitungan hunk yang malformed, command berantai/berargumen tak dikenal, kegagalan, output tak dikenal atau format nonstandar tetap mentah. Keempat filter hanya berlaku pada hasil string minimal 1 KiB.

## Sumber primer

- README / fitur dan quick start: https://github.com/decolua/9router
- Architecture overview: https://raw.githubusercontent.com/decolua/9router/master/docs/ARCHITECTURE.md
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


## Cost spike alerts

Dokumentasi [quota tracking 9Router](https://github.com/decolua/9router/blob/master/gitbook/content/en/features/quota-tracking.md) menyebut anomaly detection untuk memberi peringatan saat biaya harian melewati 2× rata-rata. D-router menambahkan alert estimasi lokal yang serupa: default 2×, dapat diatur ke 3×/5× atau dimatikan, dan hanya aktif jika estimasi hari ini serta sedikitnya tiga hari penggunaan sebelumnya dalam enam hari UTC terakhir lengkap. Hari tanpa request tidak masuk baseline; data biaya yang tidak lengkap menekan alert. Ini peringatan estimasi, bukan invoice atau pengubah routing.

## Cost & Budget

Issue [9Router #3138](https://github.com/decolua/9router/issues/3138) meminta dashboard biaya real-time dan menyebut biaya pada riwayat penggunaan sebagai post-facto; ini adalah feature request terbuka, bukan bukti bahwa 9Router sudah menyediakan halaman budget. D-router memiliki monitor global yang tetap visual, dan menambahkan cap bulanan per-provider yang melewati lane untuk request baru ketika estimasi mencapai batas.

README resmi 9Router menyatakan “Set spending limits per provider in dashboard, and 9Router respects them” ([sumber](https://github.com/decolua/9router)). Cap D-router menggunakan harga yang dimasukkan pengguna dan usage token lengkap yang tercatat untuk semua model provider sejak awal bulan UTC. Bila semua lane cocok mencapai cap, gateway mengembalikan HTTP 429; bila spend tidak diketahui dan tidak tersedia fallback lain, responsnya HTTP 503. Request berjalan dapat membuat estimasi melewati cap, jadi ini bukan batas tagihan.
