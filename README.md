# FastGitTree

Git client desktop viết bằng Rust thuần (clean-room), mục tiêu mượt 60–120 fps.

## Kiến trúc

| Crate | Vai trò |
|---|---|
| `crates/git-core` | Thư viện + CLI `git-core`. Đọc status/log/refs/stash/diff **trong tiến trình** qua libgit2 (`git2`, vendored), không spawn `git.exe` cho thao tác đọc. Chỉ fetch/pull/push (và push sau commit) gọi `git.exe`. |
| `crates/gui` | App `fast-git-tree` (egui/eframe): commit log ảo hoá + graph vẽ bằng painter (chỉ các dòng trong viewport), diff viewer ảo hoá có stage/unstage/discard từng hunk. |

Các module trong `git-core`:

- `worker.rs`: 2 luồng nền. **read** (snapshot, diff) có request mới thì hủy request cũ *của cùng repo*; diff lớn dừng giữa các file. **write** chạy mutation tuần tự; `cancel_mutations()` kill cả cây tiến trình `git.exe` (`taskkill /T` trên Windows, process group trên Unix).
- `cancel.rs`: `CancelSource`/`CancelToken` (theo generation).
- `watcher.rs`: `notify`, debounce 220 ms + trần `max_delay` (5× debounce) để build chạy liên tục vẫn refresh; bỏ qua `*.lock`, `.git/objects`, `.git/logs` và mọi path bị `.gitignore` loại trừ. GUI chỉ refresh tab đang active; tab nền được đánh dấu và refresh khi mở lại.
- `graph.rs`: chia làn; làn không dịch chuyển giữa các dòng nên đáy dòng N luôn khớp đỉnh dòng N+1 (có test bất biến trên DAG ngẫu nhiên).
- `repo.rs`: `GitEngine` (đọc + ghi qua libgit2, đảo patch để unstage/discard hunk). Diff của commit tải trước tối đa `COMMIT_LINE_BUDGET` (30.000 dòng); file vượt ngân sách được liệt kê với `omitted = true` và tải riêng khi người dùng mở.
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

## Còn lại / gợi ý bước sau

- Diff viewer: chưa chọn từng dòng để stage, chưa có chế độ side-by-side, chưa tìm kiếm trong diff.
- Chưa có: merge/rebase/cherry-pick, giải xung đột, blame, tạo tracking branch khi checkout nhánh remote (hiện checkout nhánh remote sẽ ra detached HEAD), LFS.
- Mỗi request đọc mở lại `Repository` (~1–3 ms); có thể cache theo repo trong luồng read nếu cần nhanh hơn nữa.
- Theme và danh sách repo gần đây (`%APPDATA%\FastGitTree\recent.txt`) chưa lưu tab đang mở.
