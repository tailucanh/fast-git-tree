# FastGitTree

Git client desktop viết bằng Rust thuần (clean-room), mục tiêu mượt 60–120 fps.

## Kiến trúc

| Crate | Vai trò |
|---|---|
| `crates/git-core` | Thư viện + CLI `git-core`. Đọc status/log/refs/stash/diff **trong tiến trình** qua libgit2 (`git2`, vendored), không spawn `git.exe` cho thao tác đọc. Chỉ fetch/pull/push (và push sau commit) gọi `git.exe`. |
| `crates/gui` | App `fast-git-tree` (egui/eframe): commit log ảo hoá + graph vẽ bằng painter (chỉ các dòng trong viewport), diff viewer ảo hoá có stage/unstage/discard từng hunk hoặc từng dòng. Font kiểu SourceTree: Segoe UI cho giao diện, Consolas cho code (đọc từ `%WINDIR%\Fonts`, thiếu thì dùng font mặc định của egui). |

Các module trong `git-core`:

- `worker.rs`: 2 luồng nền. **read** (snapshot, diff) có request mới thì hủy request cũ *của cùng repo*; diff lớn dừng giữa các file. **write** chạy mutation tuần tự; `cancel_mutations()` kill cả cây tiến trình `git.exe` (`taskkill /T` trên Windows, process group trên Unix).
- `cancel.rs`: `CancelSource`/`CancelToken` (theo generation).
- `watcher.rs`: `notify`, debounce 220 ms + trần `max_delay` (5× debounce) để build chạy liên tục vẫn refresh; bỏ qua `*.lock`, `.git/objects`, `.git/logs` và mọi path bị `.gitignore` loại trừ. GUI chỉ refresh tab đang active; tab nền được đánh dấu và refresh khi mở lại.
- `graph.rs`: chia làn; làn không dịch chuyển giữa các dòng nên đáy dòng N luôn khớp đỉnh dòng N+1 (có test bất biến trên DAG ngẫu nhiên).
- `repo.rs`: `GitEngine` (đọc + ghi qua libgit2, đảo patch để unstage/discard hunk).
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

## Gate (theo chuẩn rust-anything)

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Workspace đặt `unsafe_code = "forbid"`. Không dùng `todo!`/`unimplemented!`, không `unwrap`/`expect` ngoài test.

`crates/git-core/tests/spec_vs_git.rs` là spec check: dựng repo thật bằng `git.exe` (merge, tag annotated, remote ahead/behind, rename, xoá, untracked, tên file tiếng Việt có dấu cách) rồi đối chiếu log/parents, refs, ahead/behind, status (`--porcelain=v1 -z`), numstat từng commit (`-M`) và diff working tree với output của `git`.

## Hiệu năng

Diff viewer (`crates/gui/src/diff_view.rs`) chỉ làm việc với các dòng đang hiện: mỗi dòng là một galley dựng một lần rồi cache, vẽ thẳng bằng painter, dữ liệu dùng chung qua `Arc` (không sao chép). Mọi danh sách (commit log, file của commit, staged/unstaged) đều ảo hoá. Thanh trên hiển thị `UI x.x ms` (thời gian CPU của code giao diện mỗi frame).

Benchmark tự cuộn diff 3 dòng/frame trong 900 frame rồi ghi số liệu ra file:

```bash
FGT_BENCH=bench.txt FGT_BENCH_COMMIT=<oid> target/release/fast-git-tree <repo>
```

Kết quả trên repo jadx (bản release, Windows 10):

| Commit | Dòng diff | File | UI code trung bình / tệ nhất | Frame trung bình / tệ nhất | Frame > 25 ms |
|---|---|---|---|---|---|
| `0bda61a` | 21.479 | 3 | 0,27 / 1,27 ms | 1,01 / 2,42 ms | 0 |
| `be8b962` | 15.975 | 184 | 0,32 / 0,83 ms | 1,13 / 3,28 ms | 0 |

## Tab và danh sách repo

- Nút **+** (hoặc **Ctrl+T**) mở tab **New tab**: danh sách repo local giống SourceTree, có ô tìm theo tên/đường dẫn. Mỗi repo hiện nhánh, số commit ahead/behind (↑/↓), số file đang sửa (cam) và untracked (xám); các con số này tính ở luồng nền nên danh sách dài không làm đơ app. Click một repo để mở (tab New tab được thay bằng repo, như SourceTree); repo đã mở thì chuyển sang tab của nó.
- **Add…** thêm repo chứa thư mục được chọn; **Scan folder…** thêm mọi repo trong một thư mục (sâu 3 cấp, bỏ qua `node_modules`, `target`, thư mục ẩn và repo con). Chuột phải một repo: Open, Show in Explorer, Copy path, Remove from list.
- Danh sách repo lưu ở `%APPDATA%\FastGitTree\recent.txt`; các tab đang mở và tab đang chọn lưu ở `session.txt`, lần sau mở app (không truyền đường dẫn) sẽ mở lại đúng các tab đó. Chỉ tab đang chọn load ngay, các tab khác load khi được bấm vào.

## Bố cục

- Mọi chỗ chia khung đều kéo được (giống SourceTree): sidebar, commit log / phần xem commit, danh sách file / diff, Staged / Unstaged, danh sách file / ô commit message. Kích thước được giữ trong lúc app chạy, chưa lưu khi tắt app.
- Danh sách file (Staged, Unstaged, Changed Files của commit) có hai chế độ **List** (đường dẫn đầy đủ) và **Tree** (theo thư mục). Ở chế độ Tree, click thư mục để gập/mở; thư mục chỉ chứa một thư mục con được gộp thành một dòng (`src/app/ui`); nút **+** / **−** trên thư mục stage/unstage mọi file bên trong.
- Chọn nhiều file như SourceTree: click chọn một file, **Shift+click** chọn các file đang hiện giữa file click trước và file này, **Ctrl+click** thêm/bỏ một file. Diff hiện tất cả file đang chọn (nhiều file thì tải tối đa 30.000 dòng, file vượt có nút "Load diff"). Nút **+** / **−** / **↺** trên một file đang chọn, và menu chuột phải (Stage / Unstage / Discard / Copy paths), áp dụng cho cả vùng chọn; Discard nhiều file hỏi xác nhận kèm danh sách. Nút **Stage Selected** / **Unstage Selected** cạnh Stage All / Unstage All stage/unstage các file đang chọn (sáng lên khi danh sách đó có file được chọn).
- Danh sách file và commit log chỉ vẽ các dòng đang thấy; cây thư mục chỉ dựng lại khi danh sách file đổi hoặc khi gập/mở thư mục.

## Stage từng dòng

Trong **File Status**, chọn một file rồi trong diff:

- Click một dòng `+`/`-` để chọn nó; **Shift+click** hoặc kéo chuột để chọn một đoạn; **Ctrl+click** để thêm/bỏ từng dòng; **Esc** để bỏ chọn.
- Nút trên header của hunk đổi thành **Stage N Line(s)** / **Discard N Line(s)** (danh sách Unstaged) hoặc **Unstage N Line(s)** (danh sách Staged). Menu chuột phải cũng có các lệnh này.
- File bị cắt bớt vì quá dài thì hunk cuối không stage được từng phần.

## Còn lại / gợi ý bước sau

- Diff viewer: chưa có chế độ side-by-side, chưa tìm kiếm trong diff. Vùng chọn dòng chỉ nằm trong một hunk; Discard dòng/hunk chưa hỏi xác nhận.
- Chưa có: merge/rebase/cherry-pick, giải xung đột, blame, tạo tracking branch khi checkout nhánh remote (hiện checkout nhánh remote sẽ ra detached HEAD), LFS.
- Mỗi request đọc mở lại `Repository` (~1–3 ms); có thể cache theo repo trong luồng read nếu cần nhanh hơn nữa.
- Theme, cách hiển thị danh sách (List/Tree) và kích thước các khung chưa được lưu khi tắt app.
