# FastGitTree

Git client desktop viết bằng Rust thuần (clean-room), bố cục và thao tác theo SourceTree cho Windows, mục tiêu mượt 60–120 fps.

Dự án không liên quan tới Atlassian: toàn bộ code và icon là của dự án này, không chứa code hay hình ảnh của SourceTree.

![Màn hình History: đồ thị commit, chi tiết commit và diff](docs/history.png)

| File Status (giao diện tối) | Blame | Interactive rebase |
|---|---|---|
| ![File Status](docs/file-status-dark.png) | ![Blame](docs/blame-dark.png) | ![Interactive rebase](docs/rebase.png) |

## Tải về

Bản Windows 64-bit nằm ở trang [Releases](https://github.com/tailucanh/fast-git-tree/releases): tải file zip, giải nén, chạy `fast-git-tree.exe`. Máy cần có [Git for Windows](https://git-scm.com/download/win). File chạy chưa được ký số nên lần đầu Windows SmartScreen có thể cảnh báo. Các thay đổi của từng bản: [CHANGELOG.md](CHANGELOG.md).

## Kiến trúc

| Crate | Vai trò |
|---|---|
| `crates/git-core` | Thư viện + CLI `git-core`. Đọc status/log/refs/stash/diff **trong tiến trình** qua libgit2 (`git2`, vendored), gần như không spawn `git.exe` để đọc (ngoại lệ: tìm commit ở trang Search và Blame). Stage/unstage/discard cũng chạy trong tiến trình. Commit, branch, merge, rebase, tag, stash, reset, fetch/pull/push gọi `git.exe`, nên hook, ký commit và credential helper chạy như trên dòng lệnh. |
| `crates/gui` | App `fast-git-tree` (egui/eframe): commit log ảo hoá + graph vẽ bằng painter (chỉ các dòng trong viewport), diff viewer ảo hoá có stage/unstage/discard từng hunk hoặc từng dòng. Chữ giống SourceTree: Segoe UI cho giao diện, Verdana cho chi tiết commit, Consolas cho code (đọc từ `%WINDIR%\Fonts`, thiếu thì dùng font mặc định của egui). |
| `vendor/` | Bản sửa của `epaint` và `egui_glow` 0.31.1 (MIT): trên Windows chữ được vẽ bằng DirectWrite với ClearType và hinting như các app WPF. Đã sửa gì, vì sao: [vendor/README.md](vendor/README.md). |

Các module trong `git-core`:

- `worker.rs`: 2 luồng nền. **read** (snapshot, diff) có request mới thì hủy request cũ *của cùng repo*; diff lớn dừng giữa các file. **write** chạy mutation tuần tự; `cancel_mutations()` kill cả cây tiến trình `git.exe` (`taskkill /T` trên Windows, process group trên Unix).
- `cancel.rs`: `CancelSource`/`CancelToken` (theo generation).
- `watcher.rs`: `notify`, debounce 220 ms + trần `max_delay` (5× debounce) để build chạy liên tục vẫn refresh; bỏ qua `*.lock`, `.git/objects`, `.git/logs` và mọi path bị `.gitignore` loại trừ. GUI chỉ refresh tab đang active; tab nền được đánh dấu và refresh khi mở lại.
- `graph.rs`: chia làn; làn không dịch chuyển giữa các dòng nên đáy dòng N luôn khớp đỉnh dòng N+1 (có test bất biến trên DAG ngẫu nhiên).
- `repo.rs`: `GitEngine` (đọc + ghi qua libgit2, đảo patch để unstage/discard hunk).
- `ops.rs`: dựng tham số `git` cho từng hộp thoại (merge, pull, push, fetch, stash, tag, branch, reset, cherry-pick, revert, giải xung đột, Git-flow). Chỉ dựng lệnh, không chạy, nên test được từng lệnh.
- `blame.rs`: đọc `git blame --porcelain`, theo được file đổi tên, tô màu cú pháp.
- `rebase.rs`: danh sách commit rebase được và chạy `git rebase -i` với todo dựng sẵn; sửa message bằng cách tạo bản sao của commit với message mới, nên không cần trình soạn thảo.
- `patch.rs`: patch của các thay đổi chưa commit, kể cả file mới, dựng bằng một index tạm nên không đụng tới index của repo.
- `partial.rs`: dựng patch chỉ gồm các dòng được chọn trong một hunk (giống `git add -p`): dòng `-` không chọn thành context, dòng `+` không chọn bị bỏ; khi unstage/discard thì làm ngược lại rồi đảo patch. Trong một khối thay đổi, dòng xoá thứ i đi cặp với dòng thêm thứ i để giữ đúng thứ tự dòng. Diff của commit tải trước tối đa `COMMIT_LINE_BUDGET` (30.000 dòng); file vượt ngân sách được liệt kê với `omitted = true` và tải riêng khi người dùng mở.
- `syntax.rs`: tô màu cú pháp cho 24 ngôn ngữ (Rust, C/C++, C#, Java, Kotlin/Gradle, Go, JS/TS, Python, Ruby, PHP, Shell, PowerShell, SQL, Lua, YAML, TOML/INI, JSON, HTML/XML, CSS, Dart, Swift, Markdown). Lexer theo bảng, không regex, ~124 MB/s; chạy ở luồng read cùng lúc parse diff, nhớ trạng thái comment khối/chuỗi nhiều dòng riêng cho phía cũ và phía mới.

## Build

Cần Rust stable (edition 2024) và một trình biên dịch C cho libgit2 (crate `git2` vendored).

- **Windows + MSVC** (mặc định của rustup): cài workload "Desktop development with C++" của Visual Studio Build Tools.
- **Windows + GNU**: toolchain `stable-x86_64-pc-windows-gnu` cộng với GCC MinGW-w64 có trong PATH (ví dụ WinLibs: `winget install BrechtSanders.WinLibs.POSIX.UCRT`).
- **Linux/macOS**: `cc` của hệ thống là đủ (Linux cần thêm các gói dev của X11/Wayland cho eframe).

```bash
cargo build --release
target/release/fast-git-tree [đường-dẫn-repo ...]      # GUI
target/release/git-core snapshot --repo . --limit 200   # CLI, in JSON
```

### Kiểm tra giao diện khi phát triển

- `FGT_CONFIG_DIR=<thư mục>`: dùng thư mục cấu hình khác, không đụng tới cấu hình thật.
- `cargo build --release --features ui-script` rồi chạy với `FGT_SCRIPT=<file>`: app tự click/gõ theo file và lưu ảnh màn hình (cú pháp ở đầu `crates/gui/src/script.rs`). Feature này tắt mặc định.

## Gate (theo chuẩn rust-anything)

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Workspace đặt `unsafe_code = "forbid"` (trừ `vendor/`, nơi gọi DirectWrite và OpenGL). Không dùng `todo!`/`unimplemented!`, không `unwrap`/`expect` ngoài test.

`crates/git-core/tests/spec_vs_git.rs` là spec check: dựng repo thật bằng `git.exe` (merge, tag annotated, remote ahead/behind, rename, xoá, untracked, tên file tiếng Việt có dấu cách) rồi đối chiếu log/parents, refs, ahead/behind, status (`--porcelain=v1 -z`), numstat từng commit (`-M`) và diff working tree với output của `git`.

`crates/git-core/tests/ops_vs_git.rs` chạy các lệnh của từng hộp thoại trên repo thật (có remote bare) rồi kiểm tra lại kết quả bằng `git`.

## Hiệu năng

Diff viewer (`crates/gui/src/diff_view.rs`) chỉ làm việc với các dòng đang hiện: mỗi dòng là một galley dựng một lần rồi cache, vẽ thẳng bằng painter, dữ liệu dùng chung qua `Arc` (không sao chép). Mọi danh sách (commit log, file của commit, staged/unstaged) đều ảo hoá.

Benchmark tự cuộn diff 3 dòng/frame trong 900 frame rồi ghi số liệu ra file:

```bash
FGT_BENCH=bench.txt FGT_BENCH_COMMIT=<oid> target/release/fast-git-tree <repo>
```

Kết quả trên repo jadx (bản release, Windows 10):

| Commit | Dòng diff | File | UI code trung bình / tệ nhất | Frame trung bình / tệ nhất | Frame > 25 ms |
|---|---|---|---|---|---|
| `0bda61a` | 21.479 | 3 | 0,20 / 0,45 ms | 0,92 / 2,35 ms | 0 |
| `be8b962` | 15.975 | 184 | 0,24 / 0,63 ms | 1,11 / 2,75 ms | 0 |

## Giao diện

- Cửa sổ tự vẽ: thanh tiêu đề xanh chứa menu (File, Edit, View, Repository, Actions, Tools, Help), dãy tab repo có số commit ahead/behind, toolbar (Commit, Pull, Push, Fetch, Branch, Merge, Stash, Discard, Tag, Git-flow, Remote, Terminal, Explorer, Settings). Có giao diện sáng và tối.
- **File Status**: Staged / Unstaged, diff theo hunk hoặc theo dòng, ô commit có Amend, push ngay sau commit, bỏ qua hook, sign-off và message cũ.
- **History**: bảng Graph | Description | Date | Author | Commit (kéo đổi cỡ cột), lọc theo nhánh và tác giả, **Jump to** nhánh/tag/SHA. Chọn dòng *Uncommitted changes* để stage ngay tại đó. Chuột phải một commit: checkout, merge, rebase, interactive rebase, tag, branch, reset, revert, cherry-pick, copy SHA.
- **Blame** (chuột phải một file > *Blame Selected…*): commit, tác giả và ngày của từng dòng. Click một dòng để xem commit của nó, rồi *Blame Previous Revision* để xem file trước commit đó, *Back* để quay lại; double-click mở commit trong History. Esc để đóng.
- **Interactive rebase** (chuột phải một commit > *Rebase children of … interactively…*): kéo thả để đổi thứ tự, sửa message, gộp vào commit trước, xoá, hoặc dừng lại để sửa. Có cảnh báo khi trong danh sách có commit đã push.
- **Search**: tìm theo message, nội dung thay đổi, tác giả hoặc đường dẫn file.
- Sidebar: Branches, Tags, Remotes, Stashes, đều có menu chuột phải.
- Lệnh mạng chạy lâu hiện dòng `git` đang in; *Show Full Output* hiện toàn bộ. Các repo đang mở được fetch mỗi 10 phút để số commit cần pull luôn đúng (đổi hoặc tắt ở **Tools > Check Remotes for Updates**); repo cần mật khẩu thì bỏ qua chứ không hỏi, lỗi chỉ ghi vào Command History.
- Khi merge/rebase/cherry-pick/revert dở dang, một thanh hiện số xung đột cùng nút Continue / Abort. Chuột phải file xung đột: dùng bản "Mine", bản "Theirs", hoặc đánh dấu đã giải. Discard từ chối file đang xung đột để không mất phần đang sửa.

| Phím | Việc | Phím | Việc |
|---|---|---|---|
| Ctrl+1 / 2 / 3 | File Status / History / Search | Ctrl+Shift+C | Commit |
| Ctrl+T, Ctrl+W | Mở / đóng tab | Ctrl+Shift+P / L / F | Push / Pull / Fetch |
| Ctrl+Tab, Ctrl+Shift+Tab | Tab kế / trước | Ctrl+Shift+B / M / T | Branch / Merge / Tag |
| Ctrl+N, Ctrl+O | Clone / mở repo | Ctrl+Shift+S / R | Stash / Discard |
| F5 | Refresh | Ctrl+Enter | Commit (trong ô message) |

## Tab và danh sách repo

- Nút **+** (hoặc **Ctrl+T**) mở tab **New tab**: danh sách repo local giống SourceTree, có ô tìm theo tên/đường dẫn. Mỗi repo hiện nhánh, số commit ahead/behind (↑/↓), số file đang sửa (cam) và untracked (xám); các con số này tính ở luồng nền nên danh sách dài không làm đơ app. Click một repo để mở (tab New tab được thay bằng repo, như SourceTree); repo đã mở thì chuyển sang tab của nó.
- **Add…** thêm repo chứa thư mục được chọn; **Scan folder…** thêm mọi repo trong một thư mục (sâu 3 cấp, bỏ qua `node_modules`, `target`, thư mục ẩn và repo con). Chuột phải một repo: Open, Show in Explorer, Copy path, Remove from list.
- Danh sách repo lưu ở `%APPDATA%\FastGitTree\recent.txt`; các tab đang mở và tab đang chọn lưu ở `session.txt`, lần sau mở app (không truyền đường dẫn) sẽ mở lại đúng các tab đó. Chỉ tab đang chọn load ngay, các tab khác load khi được bấm vào.

## Bố cục

- Mọi chỗ chia khung đều kéo được (giống SourceTree): sidebar, commit log / phần xem commit, danh sách file / diff, Staged / Unstaged, danh sách file / ô commit message. Kích thước khung, cỡ cột, cỡ cửa sổ, giao diện sáng/tối và kiểu danh sách được lưu ở `%APPDATA%\FastGitTree\settings.txt`.
- Danh sách file (Staged, Unstaged, Changed Files của commit) có hai chế độ **List** (đường dẫn đầy đủ) và **Tree** (theo thư mục). Ở chế độ Tree, click thư mục để gập/mở; thư mục chỉ chứa một thư mục con được gộp thành một dòng (`src/app/ui`); nút **+** / **−** trên thư mục stage/unstage mọi file bên trong.
- Chọn nhiều file như SourceTree: click chọn một file, **Shift+click** chọn các file đang hiện giữa file click trước và file này, **Ctrl+click** thêm/bỏ một file. Diff hiện tất cả file đang chọn (nhiều file thì tải tối đa 30.000 dòng, file vượt có nút "Load diff"). Nút **+** / **−** / **↺** trên một file đang chọn, và menu chuột phải (Stage / Unstage / Discard / Copy paths), áp dụng cho cả vùng chọn; Discard nhiều file hỏi xác nhận kèm danh sách. Nút **Stage Selected** / **Unstage Selected** cạnh Stage All / Unstage All stage/unstage các file đang chọn (sáng lên khi danh sách đó có file được chọn).
- Danh sách file và commit log chỉ vẽ các dòng đang thấy; cây thư mục chỉ dựng lại khi danh sách file đổi hoặc khi gập/mở thư mục.

## Stage từng dòng

Trong **File Status**, chọn một file rồi trong diff:

- Click một dòng `+`/`-` để chọn nó; **Shift+click** hoặc kéo chuột để chọn một đoạn; **Ctrl+click** để thêm/bỏ từng dòng; **Esc** để bỏ chọn.
- Nút trên header của hunk đổi thành **Stage N Line(s)** / **Discard N Line(s)** (danh sách Unstaged) hoặc **Unstage N Line(s)** (danh sách Staged). Menu chuột phải cũng có các lệnh này.
- File bị cắt bớt vì quá dài thì hunk cuối không stage được từng phần.

## Copy chữ trong diff

Trong diff của một commit (History, Search):

- Kéo chuột để bôi đen chữ, kể cả qua nhiều dòng và nhiều hunk; nháy đúp chọn một từ, nháy ba lần chọn cả dòng; **Shift+click** kéo dài vùng chọn; **Ctrl+A** chọn hết.
- **Ctrl+C** hoặc chuột phải → **Copy** để copy. Chỉ copy nội dung code (không kèm số dòng, dấu `+`/`-` hay tiêu đề hunk); tab đã đổi thành dấu cách như lúc hiển thị.
- Trong **File Status**, click vẫn để chọn dòng cần stage; **Ctrl+C** copy các dòng đang chọn.

## Tìm trong diff

- **Ctrl+F** khi chuột ở trên diff (hoặc chuột phải → **Find in diff**) mở thanh tìm ở đầu diff, trong cả History, Search và File Status. Không phân biệt hoa thường.
- Mọi chỗ khớp tô vàng, chỗ đang xem tô cam; ô bên cạnh ghi `2 / 6`. **Enter** / **F3** sang chỗ kế, **Shift+Enter** / **Shift+F3** về chỗ trước (quay vòng), nút ↑ ↓ làm tương tự. Diff tự cuộn tới chỗ đang xem.
- **Esc** hoặc nút ✕ để đóng.

## Custom actions

Như SourceTree: chạy script hoặc chương trình của bạn trên repo đang mở.

- **Tools → Custom Actions…** (hoặc **Actions → Custom Actions → Edit Custom Actions…**) để thêm, sửa, xoá và đổi thứ tự. Mỗi action có tên hiện trên menu, chương trình cần chạy (nút **Browse** để chọn) và tham số.
- Trong tham số: `$REPO` là thư mục repo, `$SHA` là các commit đang chọn, `$FILE` là các file đang chọn (đường dẫn tính từ repo). Một tham số chỉ gồm `$SHA` hoặc `$FILE` thành một tham số cho mỗi commit / file; chữ trong dấu `"` là một tham số dù có dấu cách.
- Chạy từ **Actions → Custom Actions**, hoặc chuột phải một commit hay một file → **Custom Actions**.
- Mặc định action chạy trong khung tiến trình như lệnh git (có nút Cancel); xong mà có in ra gì thì hiện kết quả, có nút copy. Chọn **Open in a separate window** để chạy trong cửa sổ riêng (chương trình dòng lệnh có console riêng).
- Lưu trong `settings.txt`, mỗi action một dòng `action=`.

## Git LFS

Cần cài [Git LFS](https://git-lfs.com) (Git for Windows đã kèm sẵn).

- **Repository → Git LFS → Track / Untrack Files…**: danh sách pattern đang lưu bằng LFS (lấy từ `.gitattributes`), bỏ chọn một pattern để thôi lưu bằng LFS, ô **Track** để thêm pattern (cách nhau bằng dấu cách, ví dụ `*.psd assets/video/**`). Repo chưa cài LFS thì ô **Set Git LFS up for this repository** được chọn sẵn: chạy `git lfs install --local`, chỉ cài hook và filter cho repo này, không đụng cấu hình git chung.
- Thay đổi nằm trong `.gitattributes`: commit file này để người khác cũng nhận được.
- **Fetch / Pull / Prune LFS Content** chạy `git lfs fetch`, `git lfs pull`, `git lfs prune` trong khung tiến trình.

## Subtree

**Repository → Subtrees…** (cần `git subtree`, Git for Windows có sẵn):

- **Add / Link Subtree**: nhập nguồn (URL hoặc đường dẫn repo), branch / commit và thư mục trong repo; **Squash commits** gộp lịch sử của nguồn thành một commit. **Add Subtree** chạy `git subtree add`; chọn **Link only** nếu thư mục đã có sẵn và chỉ cần nhớ nó lấy từ đâu.
- Danh sách subtree đã liên kết, mỗi cái có **Pull** (`git subtree pull`), **Push…** (`git subtree push`, hỏi lại trước khi đẩy lên nguồn) và **Unlink** (chỉ quên liên kết, file vẫn giữ).
- Liên kết lưu trong cấu hình git của repo (`subtree.<thư mục>.url`, `.branch`, `.squash`), không lưu trong app.

## Ảnh Gravatar (tuỳ chọn, mặc định tắt)

**Tools → Gravatar Pictures** hiện ảnh tác giả từ gravatar.com ở phần chi tiết commit và ô viết commit.

- Khi bật, mỗi địa chỉ e-mail được gửi tới gravatar.com dưới dạng mã băm SHA-256 (không gửi e-mail gốc). Mã băm vẫn có thể bị dò ngược nếu ai đó có sẵn danh sách e-mail, nên tuỳ chọn này mặc định tắt và khi tắt app không gửi gì.
- Ảnh tải ở luồng nền bằng `curl` của hệ thống (Windows 10 trở lên có sẵn) và được giữ 7 ngày trong thư mục `avatars` cạnh `settings.txt`. Ai không có ảnh hoặc không có mạng thì vẫn hiện ô màu với chữ cái đầu.

## Còn lại / gợi ý bước sau

- Chưa có so với SourceTree: bookmarks sidebar (danh sách repo ở tab New tab đã thay được phần lớn).
- Vùng chọn dòng để stage chỉ nằm trong một hunk. Không làm diff side-by-side, vì SourceTree cũng không có.
- Mỗi request đọc mở lại `Repository` (~1–3 ms). Chưa cache, vì phần lợi nhỏ mà dễ đọc trạng thái cũ khi repo đổi từ bên ngoài.
