# D-router

**D-router** adalah gateway API AI lokal berbasis Rust. Satu endpoint menerima request OpenAI-compatible, lalu memilih provider sesuai alias model, tier fallback, dan prioritas. Dashboard lokal mengelola koneksi serta menampilkan ringkasan pemakaian.

> Status: fondasi v0.1. Ini belum menyamai seluruh cakupan 9Router. Analytics penggunaan kini tersimpan di SQLite lokal dengan breakdown per model/provider/hari dan estimasi biaya memakai tarif USD yang kamu masukkan sendiri. Translasi streaming dasar OpenAI ↔ Anthropic, pelacakan header kuota generik, OAuth Authorization Code + PKCE generik, combo sequential dan round-robin, serta pengelolaan API key per-client di dashboard tersedia; key baru hanya ditampilkan sekali dan config menyimpan hash-nya. Rangkaian token saver juga tersedia: RTK aktif secara default, ditambah Caveman, Ponytail, dan proxy Headroom opsional. Integrasi login vendor, semantik kuota spesifik layanan, smart routing, cakupan RTK penuh di luar filter yang ada, dan fitur cloud belum diimplementasikan.

## Mulai

Butuh Rust stable dan Cargo.

```bash
cd /workspace/d-router
cargo run --release
```

Buka dashboard di `http://127.0.0.1:20128`. Secara default server hanya bind ke loopback. Konfigurasi disimpan di `~/.config/d-router/config.json`; riwayat penggunaan ada di `~/.config/d-router/usage.sqlite`. File lokal diberi permission `0600` pada Unix.

Untuk port dan lokasi konfigurasi alternatif:

```bash
D_ROUTER_PORT=20128 D_ROUTER_CONFIG=/path/aman/d-router.json D_ROUTER_USAGE_DB=/path/aman/usage.sqlite cargo run --release
```

## Tambahkan provider

Dari dashboard pilih **Add provider**, lalu isi nama, base URL, format wire, tier, dan mapping model. Pilih **Quick setup** untuk mengisi endpoint umum (OpenAI, Anthropic, Google Gemini, Groq, Mistral, DeepSeek, xAI, OpenRouter, Together AI, Fireworks AI, Perplexity, Cerebras, Cohere, Vercel AI Gateway, Ollama) beserta ikonnya. Contoh mapping:

```text
workhorse=gpt-4.1
fast=gpt-4.1-mini
```

Sisi kiri adalah nama publik yang dipakai client; sisi kanan adalah ID model di provider. Base URL remote harus HTTPS.

Selain alias persis, client dapat menulis **`selector-provider/alias`** untuk menunjuk lane tertentu. Selector adalah nama provider yang di-slug (huruf kecil; spasi dan simbol menjadi `-`) atau id provider, sedangkan bagian setelah garis miring adalah alias tersimpan. Provider bernama `Primary Lane` dengan alias `workhorse` dapat dipanggil sebagai `primary-lane/workhorse`. Alias persis selalu diutamakan, sehingga alias yang memang mengandung `/` tetap bekerja, dan `GET /v1/models` menampilkan bentuk biasa maupun bentuk ber-prefix. Ini memudahkan pemilihan lane saat beberapa provider memakai alias yang sama, seperti sintaks `kr/claude-sonnet-4.5` pada 9Router; anggaran, cooldown, dan fallback tetap berlaku seperti biasa. Riwayat pemakaian, analytics, dan estimasi biaya tetap dicatat dengan alias tersimpan (mis. `shared`), jadi tarif model yang sudah ada langsung berlaku untuk request ber-prefix. Provider dengan tier sama dan prioritas sama dirotasi; urutan fallback adalah **Subscription → Cheap → Free**, kemudian nilai prioritas yang lebih kecil dicoba lebih dulu. Maksimal percobaan dapat diatur di dashboard.

Setiap provider dapat memiliki beberapa akun kredensial. Dashboard menyediakan **Round-robin** atau **Priority** (angka prioritas lebih kecil dicoba lebih dulu), serta tambah, edit, nonaktifkan, dan hapus akun. API key dan token hanya dapat ditulis—nilai yang tersimpan tidak dikirim kembali ke dashboard atau endpoint admin. HTTP `401`, `402`, `403`, dan `429` memberi cooldown pada akun terkait agar akun berikutnya bisa dicoba. Config lama dengan `api_key`/`oauth` di level provider tetap dibaca sebagai akun **Default** dan dikonversi hanya saat akun dikelola atau token perlu diperbarui.

Mapping model boleh dikosongkan saat membuat provider. Setelah provider OpenAI-compatible disimpan, pilih **Discover** pada lane untuk mengambil ID dari endpoint `/models` menggunakan kredensial provider yang tersimpan lokal; pilih ID yang diperlukan, atur alias publiknya, lalu impor. Alias yang sudah ada pada provider tersebut akan diperbarui. Discovery membaca satu respons (belum mengikuti pagination), membatasi respons ke 1 MiB dan 500 ID unik, serta tidak menampilkan body error upstream. Untuk [Gemini OpenAI compatibility](https://ai.google.dev/gemini-api/docs/openai), gunakan base URL `https://generativelanguage.googleapis.com/v1beta/openai/`. Dukungan fitur endpoint kompatibilitas tetap ditentukan oleh upstream; tidak semua parameter OpenAI dijamin didukung.

### Vercel AI Gateway

Pilih preset **Vercel AI Gateway** saat menambah provider. Preset mengisi nama, base URL `https://ai-gateway.vercel.sh/v1`, dan format OpenAI-compatible; Anda hanya perlu menempelkan AI Gateway API key dari dashboard Vercel lalu menekan **Save provider**. ID model gateway memakai bentuk `provider/model`, misalnya `anthropic/claude-sonnet-4.5`. Petakan ke alias publik lewat **Discover** atau isi manual:

```text
sonnet=anthropic/claude-sonnet-4.5
```

Alias persis diutamakan, jadi alias yang mengandung `/` tetap bekerja walau ada provider lain bernama `anthropic`. Jika client membutuhkan protokol Claude asli, ubah **Wire format** ke Anthropic Messages dan pertahankan base URL yang sama; API Gateway menerima kedua bentuk. Preset hanya mengisi nilai awal—tier, prioritas, model, dan kredensial tetap diatur seperti provider lain.

## Combo model

Di dashboard, buat combo dengan nama publik unik dan minimal dua target yang sudah ada; setiap target menunjuk ke pasangan provider dan alias model tertentu. Pilih **Sequential fallback** (default) untuk selalu memulai dari target pertama, atau **Round-robin start** untuk memutar target awal pada setiap request. Setelah target gagal, request mencoba target berikutnya; pada round-robin urutannya berputar mengikuti daftar target. Cooldown provider/akun dilewati. Pengaturan **Maximum provider attempts** membatasi jumlah percobaan per request, sampai maksimum 12. Nama combo dipakai client sebagai nilai `model` dan muncul di `GET /v1/models` selama setidaknya satu target aktif. Provider yang masih dipakai combo tidak dapat dihapus sebelum combo diedit atau dihapus.

**Smart routing** tetap belum didukung karena D-router belum mengumpulkan sinyal routing yang andal untuk memilih target secara dinamis; opsi tersebut ditandai unsupported di dashboard. **Fusion** yang menggabungkan beberapa jawaban juga belum tersedia. Untuk streaming, fallback terjadi sebelum upstream mengirim respons sukses **dan** selama upstream belum mengirim satu byte pun: bila lane tidak mengirim data dalam 30 detik, request dicatat gagal (`stream_idle_timeout`) lalu dicoba ke lane berikutnya. Setelah byte pertama diterima, kegagalan tidak bisa dialihkan lagi tanpa menduplikasi output.

Kegagalan transport dan HTTP `408`, `429`, `502`, `503`, atau `504` memberi provider cooldown runtime. Backoff default bertambah dari 2 detik sampai maksimum 5 menit; `Retry-After` upstream dipakai jika valid dan dibatasi 5 menit. Request berikutnya melewati provider yang masih cooldown, sukses menghapus statusnya, dan dashboard menampilkan sisa waktunya. Status ini hanya in-memory dan reset saat D-router restart; ini bukan quota probe atau reset-window khusus vendor.

Dashboard juga mencatat `RateLimit-Limit`, `RateLimit-Remaining`, `RateLimit-Reset` (detik relatif), serta `Retry-After` yang valid dari response upstream. Snapshot digabung per provider: header yang hilang atau malformed tidak menghapus nilai valid sebelumnya; waktu observasi terakhir ditampilkan supaya status lama mudah dikenali. Parser mengabaikan header multi-policy yang ambigu dan reset lebih dari setahun; `Retry-After` dibatasi maksimum 5 menit. Data kuota hanya in-memory dan tidak dipakai untuk routing. D-router tidak menafsirkan aturan atau satuan kuota spesifik vendor, tidak melakukan probe kuota, dan tidak menjamin bahwa provider memakai semantik header yang sama.

## Token savers

Panel **Routing settings** mengatur empat mekanisme hemat token. Semuanya berjalan pada request masuk sebelum diteruskan ke provider dan tidak pernah membaca isi response stream.

- **RTK tool-output compression** aktif secara default. Untuk hasil tool berupa string minimal 1 KiB ia memampatkan run baris yang identik menjadi satu baris dengan penanda jumlah pengulangan, serta run baris kosong persis menjadi maksimal satu baris kosong. Baris berisi spasi dan konten non-string tidak diubah. Angka byte di log adalah UTF-8, bukan token.
- **Command-aware filters** berjalan selama RTK aktif. Command yang dikenali persis: `cargo test` (menghapus baris tes lulus hanya bila ringkasan sukses ada), `cargo build`/`check`/`clippy` (menghapus progres kompilasi hanya bila tidak ada warning/error dan ada baris `Finished`), `pytest` (menghapus baris `PASSED` hanya bila tidak ada kegagalan), `go test` (menghapus `=== RUN`/`--- PASS` hanya bila paket berhasil), `find`/`ls` (melipat path berulang), serta `git status`/`log`/`diff` seperti sebelumnya. Output tool yang tidak cocok dengan command apa pun ikut dideteksi dari bentuk isinya untuk filter yang sama. Kegagalan, warning, hunk malformed, dan format tak dikenal tetap mentah.
- **Caveman mode** menambahkan instruksi system agar jawaban ditulis singkat dan padat tanpa menghilangkan fakta teknis, kode, path, angka, perintah, pesan error, atau peringatan keselamatan.
- **Ponytail mode** (`off`/`lite`/`full`/`ultra`) menambahkan instruksi gaya YAGNI: `lite` menyebut alternatif paling sederhana, `full` mewajibkan tangga standard library → fitur platform → dependensi yang sudah ada → implementasi terkecil, `ultra` meminta diff terpendek yang bekerja. Validasi input, error handling yang mencegah kehilangan data, keamanan, dan aksesibilitas selalu dipertahankan.
- **Headroom** menerima base URL proxy `/v1/compress` opsional yang dipanggil setelah RTK dan injeksi prompt. Remote host wajib HTTPS; HTTP hanya untuk loopback; URL tanpa kredensial/query/fragment. Timeout 15 detik, redirect tidak diikuti, respons dibatasi 8 MiB, dan kegagalan apa pun membuat request asli diteruskan apa adanya (fail-open).

Kirim header `X-9Router-Token-Saver: off` (juga menerima `false`, `0`, `disabled`) untuk melewati seluruh token saver pada satu request. Nilai header ini tidak diteruskan ke provider.

## Alerts

Panel **Alerts** menampilkan peringatan lokal saat sisa kuota terlapor mencapai ambang (default 20%), provider/akun sedang cooldown, atau estimasi budget bulanan mencapai ambang (default 80%). Deteksi cost spike membandingkan estimasi hari ini dengan rata-rata hari penggunaan sebelumnya dalam enam hari UTC terakhir; perlu sedikitnya tiga hari dengan biaya lengkap. Default-nya memberi peringatan di atas 2× rata-rata, dengan pilihan 3×, 5×, atau off. Data biaya tidak lengkap meniadakan peringatan agar tidak dianggap sebagai nol atau anomali. Ambang dapat diubah di panel dan status alert dapat di-acknowledge atau dibuka kembali; preferensi serta acknowledgement disimpan di `localStorage` browser tersebut. Sinyal kuota hanya memakai header generik yang memang sudah diamati, cooldown berasal dari status runtime lokal, dan peringatan budget hanya muncul jika estimasi lengkap tersedia. Alert tidak melakukan probe atau mengubah routing.

Pada menu **Webhooks**, tujuan HTTPS dapat disimpan untuk mengirim notifikasi secara manual. Tidak ada pengiriman otomatis: tombol **Send test** hanya mengirim event sintetis, sedangkan **Send active alerts** mengirim hingga 25 alert aktif (alert critical lebih dulu) berisi kategori, severity, judul, detail, dan waktu observasi; nama provider/akun dapat muncul dalam detail tersebut. UI melaporkan jumlah yang terkirim serta alert tambahan yang tidak masuk batch. URL disimpan dalam file konfigurasi lokal (termasuk token yang mungkin ada pada path/query) dan tidak pernah dikembalikan oleh API. Lindungi file konfigurasi; secret lokal belum dienkripsi. Remote webhook wajib HTTPS, redirect tidak diikuti, dan tujuan yang mengarah ke IP nonpublik ditolak saat delivery. HTTP hanya diterima untuk loopback lokal.

D-router menerima provider OpenAI-compatible dan Anthropic Messages. Kredensial API key dan OAuth disimpan di file konfigurasi lokal; dashboard tidak pernah mengirimkannya kembali saat menampilkan daftar provider. OAuth Authorization Code + PKCE dan refresh-token generik tersedia, tetapi integrasi login/device-code khusus vendor belum tersedia.

### OAuth Authorization Code + PKCE generik

Gunakan hanya untuk server OAuth 2.0 yang mendukung Authorization Code dengan PKCE S256 dan token JSON standar. Pada **Add provider → OAuth**, isi authorization endpoint, token endpoint, client ID, dan callback URI yang terdaftar persis di server OAuth. Client secret boleh dikosongkan untuk public client; bila diisi, D-router mengirimkannya sebagai `client_secret` di body token request (`client_secret_post`). Scope opsional ditulis dipisahkan spasi. Setelah provider tersimpan, pilih **Authorize** pada lane tersebut dan selesaikan persetujuan di server OAuth.

Untuk konfigurasi default, daftarkan callback `http://127.0.0.1:20128/oauth/callback`. Sesuaikan port/alamat bila instance berbeda. Callback wajib memakai path `/oauth/callback` tanpa query atau fragment; HTTP hanya diizinkan untuk loopback, sedangkan callback HTTPS remote dapat dipakai melalui reverse proxy TLS yang mempertahankan header `Host` asli. State acak berumur lima menit dan hanya bisa dipakai sekali; verifier PKCE tidak dikirim ke browser. Token endpoint harus HTTPS (atau HTTP loopback untuk pengembangan), tanpa query/fragment atau kredensial tertanam. D-router menolak redirect dari token endpoint dan membatasi respons token menjadi 1 MiB.

Respons token harus berupa JSON dengan `access_token`; `refresh_token` dan `expires_in` diterima bila tersedia. Jika `refresh_token` tidak diberikan, D-router mempertahankan token refresh sebelumnya. Bila field Authorization Code mulai dikonfigurasi, endpoint dan callback wajib lengkap saat provider disimpan; konfigurasi refresh-only/manual tetap bisa digunakan tanpa authorization endpoint. Callback hanya menyimpan token dan mengarahkan kembali ke dashboard; token tidak ditampilkan ke browser atau log aplikasi.

State dan verifier sementara hanya berada di memori, sehingga restart menggagalkan login yang belum selesai. Token, client secret, dan API key disimpan sebagai plaintext di file konfigurasi lokal; pada Unix file ditulis dengan permission `0600`, tetapi D-router belum mengenkripsi secret-at-rest. Lindungi akun OS dan backup konfigurasi. Endpoint token dipanggil langsung oleh D-router, jadi host-nya harus dapat dijangkau dari mesin gateway.

Ini bukan adaptor vendor: device-code flow, token format nonstandar, pertukaran client-secret melalui HTTP Basic, token endpoint redirect, pemilihan endpoint dinamis, serta aturan provider-specific tidak didukung. OAuth server/vendor tetap harus mengizinkan callback, grant, scope, dan metode autentikasi tersebut.

## Hubungkan client

Endpoint OpenAI-compatible: `http://127.0.0.1:20128/v1`.

Tanpa API key, endpoint hanya aman dipakai pada host loopback lokal. Untuk meminta autentikasi pada API:

```bash
export D_ROUTER_API_KEY='ganti-dengan-kunci-lokal-yang-kuat'
cargo run --release
```

Atau, buka **API Keys** di dashboard dan buat key terpisah untuk setiap aplikasi/client. Pembuatan key menyalakan kewajiban key untuk endpoint `/v1`; key dapat dinonaktifkan atau dicabut tanpa memengaruhi client lain. Nilai lengkap hanya muncul pada respons pembuatan dan tidak dapat dibaca ulang; konfigurasi lokal menyimpan hash SHA-256. `D_ROUTER_API_KEY` lama tetap diterima sebagai key bersama. Mematikan kewajiban key akan membuka akses `/v1` tanpa autentikasi bila `D_ROUTER_API_KEY` tidak disetel.

Contoh request:

```bash
curl http://127.0.0.1:20128/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -H 'Authorization: Bearer ganti-dengan-kunci-lokal-yang-kuat' \
  -d '{"model":"workhorse","messages":[{"role":"user","content":"Jelaskan Rust ownership dalam satu paragraf."}]}'
```

Endpoint yang tersedia:

Untuk `/api/*`, `D_ROUTER_ADMIN_TOKEN` diperiksa bila disetel; pada mode loopback default, token dapat tidak disetel sehingga akses manajemen tetap lokal. Bind non-loopback selalu mensyaratkan token admin dan sedikitnya satu API key aktif.

| Endpoint | Keterangan |
| --- | --- |
| `GET /healthz` | Health check tanpa autentikasi |
| `GET /v1/models` | Alias provider dan combo yang punya target aktif; memakai API key bila dikonfigurasi |
| `POST /v1/chat/completions` | Chat Completions; streaming diteruskan ke provider OpenAI-compatible atau diterjemahkan dari Anthropic |
| `POST /v1/messages` | Anthropic Messages, termasuk streaming ke provider Anthropic atau diterjemahkan dari OpenAI-compatible |
| `POST /v1/messages/count_tokens` | Estimasi `input_tokens` lokal untuk body Anthropic Messages; tidak memerlukan provider, tidak memanggil upstream, dan tidak mencatat usage |
| `GET /api/logs` | 200 request terbaru beserta semua percobaan upstream per request, berurutan; hanya metadata, admin token diperlukan |
| `GET /api/analytics?period=24h\|7d\|30d\|all` | Analytics lokal per model/provider/hari, termasuk estimasi biaya USD atau `null` bila tarif/usage tidak lengkap; admin token diperlukan |
| `GET /api/latency?period=24h\|7d\|30d\|all` | Latency lokal per provider/model: p50, p95, jumlah attempt dan success rate; hanya membaca riwayat tersimpan, admin token diperlukan |
| `GET /api/budget` | Ringkasan biaya estimasi bulan berjalan (UTC), breakdown per model/provider/hari, limit bulanan, dan estimasi harian bergulir untuk Alerts; admin token diperlukan |
| `PUT /api/budget` | Menyimpan `monthly_budget_usd` positif atau `null` untuk menghapus limit; admin token diperlukan |
| `GET /api/alerts/webhook` | Mengembalikan apakah tujuan webhook tersimpan; URL tidak dikembalikan; admin token diperlukan |
| `PUT /api/alerts/webhook` | Menyimpan URL HTTPS atau HTTP loopback untuk delivery alert manual; admin token diperlukan |
| `DELETE /api/alerts/webhook` | Menghapus tujuan webhook tersimpan; admin token diperlukan |
| `POST /api/alerts/webhook/test` | Mengirim event tes sintetis ke tujuan tersimpan; admin token diperlukan |
| `POST /api/alerts/webhook/send` | Mengirim batch maksimal 25 alert aktif berisi metadata terbatas; admin token diperlukan |
| `PUT /api/providers/{id}/budget` | Menyimpan cap USD bulanan positif per provider, atau `null` untuk menghapusnya; admin token diperlukan |
| `GET /api/model-prices` | Daftar tarif model yang disimpan lokal; admin token diperlukan |
| `PUT /api/model-prices/{model}` | Membuat atau memperbarui tarif USD input/output per sejuta token; admin token diperlukan |
| `DELETE /api/model-prices/{model}` | Menghapus tarif model; admin token diperlukan |
| `GET /api/client-keys` | Daftar metadata key client dan status kewajiban autentikasi; nilai rahasia/hash tidak dikembalikan; admin token diperlukan |
| `POST /api/client-keys` | Membuat key untuk satu client; nilai lengkap hanya muncul pada respons ini; admin token diperlukan |
| `PUT /api/client-keys/{id}` | Mengaktifkan atau menonaktifkan key client; admin token diperlukan |
| `DELETE /api/client-keys/{id}` | Mencabut key client; admin token diperlukan |
| `PUT /api/client-keys/settings` | Mengatur apakah endpoint `/v1` mewajibkan key terkelola; admin token diperlukan |
| `GET /api/combos` | Daftar combo model; admin token diperlukan |
| `POST /api/combos` | Membuat combo; nama dan semua target divalidasi terhadap provider/model yang ada |
| `PUT /api/combos/{id}` | Mengganti nama, strategi (`sequential` atau `round_robin`), atau urutan target combo |
| `DELETE /api/combos/{id}` | Menghapus combo |
| `GET /api/providers/{id}/accounts` | Daftar metadata akun tanpa nilai rahasia; admin token diperlukan |
| `POST /api/providers/{id}/accounts` | Menambahkan akun credential; admin token diperlukan |
| `PUT /api/providers/{id}/accounts/{account_id}` | Mengedit akun, mengganti key bila diisi, atau menonaktifkannya; admin token diperlukan |
| `DELETE /api/providers/{id}/accounts/{account_id}` | Menghapus akun credential; admin token diperlukan |
| `PUT /api/providers/{id}/accounts/selection` | Memilih `round_robin` atau `priority`; admin token diperlukan |
| `POST /api/providers/{id}/oauth/start` | Memulai Authorization Code + PKCE untuk akun OAuth yang dikonfigurasi; admin token diperlukan |
| `POST /api/providers/{id}/models/discover` | Mengambil ID dari `/models` provider OpenAI-compatible dengan auth tersimpan; admin token diperlukan |
| `POST /api/providers/{id}/models/import` | Menambah atau memperbarui alias model provider; admin token diperlukan |
| `GET /oauth/callback` | Callback terdaftar; memvalidasi state/host, menukar code, lalu menyimpan token |
| `/api/*` | Dashboard, konfigurasi provider, status cooldown, setting, dan log metadata |

### Streaming

Kedua endpoint menerima `"stream": true`.

Selama menunggu byte pertama (maksimum 30 detik), D-router belum menganggap lane berhasil: timeout, stream yang langsung tertutup, atau error transport sebelum ada data dicatat sebagai kegagalan dan lane berikutnya dicoba. Setelah data pertama tiba, lane dianggap terpilih. Ketika stream berjalan tetapi berhenti mengirim data, gateway menyisipkan komentar SSE `: ping` setiap 15 detik agar client tidak menganggap koneksi mati; komentar ini diabaikan parser SSE OpenAI maupun Anthropic dan tidak mengubah event yang diteruskan. Semua angka waktu tersebut adalah konstanta internal, bukan pengaturan dashboard. OpenAI-compatible ke OpenAI-compatible diteruskan apa adanya; lintas format, D-router menerjemahkan event SSE teks dan function/tool-call secara bertahap tanpa menampung seluruh jawaban. Alias model tetap menjadi model yang terlihat client. Analytics membaca usage chunk OpenAI-compatible (`prompt_tokens`/`completion_tokens`, atau `input_tokens`/`output_tokens`) dan event usage Anthropic (`message_start`/`message_delta`), lalu memperbarui jumlah token pada record request yang sama di SQLite. Hanya metadata agregat request dan jumlah token yang disimpan—bukan isi prompt, response, atau kredensial. Untuk request OpenAI ke provider Anthropic, set `"stream_options":{"include_usage":true}` bila ingin chunk usage final pada stream yang diterima client. Jika upstream tidak mengirim usage, token yang tidak dilaporkan tetap bernilai 0; D-router tidak menebak atau menghitungnya sendiri. Konten media/non-teks dan ekstensi event khusus provider belum diterjemahkan.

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
cargo run --release
```

Dashboard meminta `D_ROUTER_ADMIN_TOKEN` saat pertama kali memanggil API; token hanya disimpan di `sessionStorage` tab browser tersebut. Letakkan D-router di belakang TLS/reverse proxy bila diakses dari jaringan. Jangan commit file konfigurasi atau kredensial.

> Catatan penyimpanan: konfigurasi saat ini memakai JSON lokal berpermission `0600` di Unix, bukan enkripsi-at-rest. Lindungi akun OS dan backup file konfigurasi dengan semestinya.

## Fitur v0.1

- OpenAI Chat Completions dan daftar model alias, termasuk penargetan langsung `selector-provider/alias` (nama provider di-slug atau id provider) di samping alias persis dan combo.
- Adaptasi request/response dasar antara OpenAI Chat dan Anthropic Messages, termasuk tool calls non-streaming.
- Provider custom dengan API key, generic OAuth 2.0 Authorization Code + PKCE, atau refresh-token.
- Fallback Subscription → Cheap → Free, prioritas, dan round-robin di antara lane yang setara; akun per provider dapat dipilih round-robin atau prioritas, masing-masing dengan cooldown dan fallback; combo bernama mendukung sequential fallback (default) atau round-robin start atas target provider/model eksplisit.
- Cap estimasi bulanan per provider dengan fallback ketika cap tercapai; spend yang tak dapat dihitung membuat provider bercap dilewati. Ini bukan jaminan batas tagihan dan request berjalan dapat overshoot.
- Cooldown transient per provider untuk network error dan HTTP 408/502/503/504, serta cooldown per akun untuk HTTP 401/402/403/429. Backoff eksponensial dibatasi dan `Retry-After` upstream digunakan bila valid.
- Dashboard pengelolaan provider, pengujian koneksi lewat `GET /models`, discovery `/models` OpenAI-compatible dengan import alias (respons dibatasi 1 MiB, redirect dinonaktifkan, dan detail error upstream tidak diteruskan), API key per-client dengan hash-only storage, pengaturan fallback, request log yang mengelompokkan percobaan failover berdasarkan satu ID request (provider, akun, model upstream, urutan, status, dan kategori kegagalan) serta ekspor CSV sesuai filter, ringkasan quota/cooldown dari header generik, Alerts lokal untuk sinyal kuota/cooldown, estimasi budget, dan lonjakan biaya harian, pengiriman webhook manual untuk metadata alert, serta analytics SQLite persisten per model/provider/hari. Request log mencakup 200 request terbaru tanpa memotong percobaan dari trace yang sama. Log dan ekspor hanya memuat metadata—bukan isi prompt/response, header autentikasi, token, atau kredensial. Tarif USD per model dapat dikelola dari dashboard/API; estimasi biaya hanya tersedia jika rate dan kedua hitungan token tersedia. Statistik menghitung setiap percobaan upstream; token streaming maupun non-streaming hanya dihitung jika upstream melaporkan usage.
- Halaman **Client Setup** menyiapkan endpoint `/v1`, memilih model aktif, lalu menghasilkan contoh cURL atau OpenAI Python SDK untuk Chat Completions. Key tidak disisipkan: cURL memakai placeholder, sementara Python membaca `D_ROUTER_API_KEY` dari environment. Ini belum mengonfigurasi aplikasi CLI/vendor secara otomatis.
- **Request playground** mengirim satu request Chat Completions melalui route aktif, dengan pesan user, system instruction opsional, dan client API key opsional. Key dihapus dari form saat request dimulai dan tidak disimpan; playground menampilkan status HTTP, latency, token usage yang dilaporkan, serta response/error. Mengirim request dapat memakai kuota atau menimbulkan biaya upstream; isi request/response tidak disimpan di request log.
- **Latency Insights** membandingkan p50/p95 dan success rate per provider/model dari attempt upstream yang tersimpan; tidak melakukan probe atau panggilan provider.
- Streaming passthrough untuk OpenAI-compatible, plus translasi SSE dasar dua arah untuk teks dan function/tool calls.
- RTK tool-output compression aktif secara default untuk string teks hasil tool minimal 1 KiB: OpenAI `role: "tool"` dan Anthropic `tool_result` setelah translasi request. Run baris identik dilipat menjadi satu baris dengan jumlah pengulangan, dan run baris kosong persis (LF/CRLF) dipadatkan menjadi paling banyak satu baris kosong; baris berisi spasi, pesan non-tool, dan konten non-string OpenAI tidak dikompaksi. Log mencatat jumlah hasil yang berubah serta byte UTF-8 sebelum/sesudah; angka byte bukan ukuran token atau jaminan penghematan token.
- Filter command-aware dan auto-deteksi: `cargo test`, `cargo build`/`check`/`clippy`, `pytest`, `go test`, `find`/`ls`, serta `git status`/`log`/`diff` versi plain. Output yang tidak cocok command apa pun dideteksi dari bentuknya untuk filter yang sama. Kegagalan tes, warning build, binary/combined diff, hunk dengan hitungan tidak cocok, command berantai, dan format tak dikenal tetap mentah; filter yang membuat output lebih besar tidak diterapkan. Hasil ≥1 KiB saja yang diproses. Ini belum merupakan dukungan RTK umum atau klaim dukungan 100+ command.
- Caveman dan Ponytail (`off`/`lite`/`full`/`ultra`) menyuntikkan instruksi system tambahan tanpa menghapus instruksi yang sudah ada; injeksi bersifat idempoten. Proxy Headroom opsional memanggil `/v1/compress` setelah RTK dan injeksi prompt, dengan validasi URL, timeout, batas ukuran, dan fallback ke prompt asli. Header `X-9Router-Token-Saver: off` melewati semuanya untuk satu request.
- Tidak menyimpan isi prompt/response dalam log.

## Belum ada

- Integrasi OAuth/device-login dan refresh-token khusus vendor, quota probe, interpretasi semantik/reset kuota khusus vendor, cooldown yang sadar kuota/vendor (cooldown transient generik sudah ada), combo fusion, smart routing dinamis, live price-list sync, dan cloud sync.
- Event streaming media/non-teks, blok konten vendor khusus, dan ekstensi event provider belum dinormalisasi. Untuk streaming OpenAI ke Anthropic, usage chunk yang diteruskan ke client hanya disertakan bila `stream_options.include_usage=true`; bila upstream tidak mengirim usage, analytics tidak dapat menghitung token.
- Cakupan RTK penuh seperti acuan (ratusan command/format dan filter bahasa lain), serta API Responses, embeddings, audio/image/video, web tools, dan executor vendor khusus.
- Riwayat analytics tersimpan di SQLite lokal; konfigurasi provider tetap JSON. Enkripsi secret-at-rest belum tersedia.

Desain internal v0.1 menjaga provider dan model mapping sebagai record terpisah supaya registry, executor khusus, quota plugin, dan penyimpanan konfigurasi terstruktur bisa ditambahkan tanpa mengubah endpoint client.

## Pengujian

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
```

## Referensi

D-router dibuat dari awal dengan mengambil inspirasi kemampuan gateway yang didokumentasikan oleh [9Router](https://github.com/decolua/9router). Implementasi ini bukan salinan source code 9Router dan belum menyediakan seluruh fiturnya.
