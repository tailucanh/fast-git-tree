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
- `repo.rs`: `GitEngine` (đọc + ghi qua libgit2, đảo patch để unstage/discard hunk).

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

## Còn lại / gợi ý bước sau

- Diff viewer dùng hàng cao cố định (20 px) và `ScrollArea::show_rows`; chưa có tô màu cú pháp, chưa chọn từng dòng để stage.
- Chưa có: merge/rebase/cherry-pick, giải xung đột, blame, tạo tracking branch khi checkout nhánh remote (hiện checkout nhánh remote sẽ ra detached HEAD), LFS.
- Mỗi request đọc mở lại `Repository` (~1–3 ms); có thể cache theo repo trong luồng read nếu cần nhanh hơn nữa.
- Theme và danh sách repo gần đây (`%APPDATA%\FastGitTree\recent.txt`) chưa lưu tab đang mở.
