# Changelog

## Chưa phát hành

### Mới

- Bôi đen và copy chữ trong diff của commit: kéo chuột qua nhiều dòng, nháy đúp chọn từ, nháy ba lần chọn dòng, Shift+click, Ctrl+A, Ctrl+C và mục **Copy** ở menu chuột phải. Trong File Status, Ctrl+C copy các dòng đang chọn để stage.

### Sửa

- Thanh cuộn không nhìn thấy (vẫn kéo và cuộn chuột được): egui vẽ nó bằng màu nền của widget, trùng màu nền danh sách. Giờ mọi thanh cuộn (log, diff, danh sách file, sidebar, blame, rebase, hộp thoại, danh sách xổ xuống) có rãnh xám và tay kéo đậm dần khi rê chuột và khi kéo, như thanh cuộn của Windows.
- Xem commit: cuộn danh sách file làm diff cuộn theo (và ngược lại), vì hai vùng dùng chung một id cuộn. Giờ mỗi vùng cuộn riêng.
- Sidebar: số commit cần push/pull cạnh tên nhánh (ví dụ `1↑`, `2↓`) in đậm, màu chữ chính thay vì màu nhạt.

## 0.2.0 - 2026-12-17

Giao diện mới theo bố cục SourceTree, và những lệnh git còn thiếu ở bản đầu.

### Mới

- Bố cục theo SourceTree: menu trên thanh tiêu đề, tab repo, toolbar, sidebar Branches / Tags / Remotes / Stashes, giao diện sáng và tối.
- Hộp thoại cho Branch, Merge, Push, Pull, Fetch, Stash, Tag, Reset, Git-flow, Clone; rebase, cherry-pick và revert từ menu chuột phải của commit; thanh Continue / Abort khi merge hoặc rebase dở dang.
- Chữ giống SourceTree: cùng font, cỡ, màu, và cùng cách vẽ của Windows (ClearType, hinting). Diff xếp dòng sát như SourceTree, số dòng đứng yên khi cuộn ngang, dấu cách hiện thành chấm mờ. Hiện được chữ Trung, Nhật, Hàn.
- **Blame**: ai sửa dòng nào, ở commit nào; xem tiếp file trước commit đó.
- **Interactive rebase**: sắp xếp lại, sửa message, gộp, xoá, hoặc dừng lại để sửa từng commit.
- So sánh file và gỡ xung đột bằng chương trình ngoài (VS Code, WinMerge, Beyond Compare, KDiff3, Meld…): Ctrl+D hoặc menu chuột phải, chọn chương trình trong Tools > External Diff and Merge Tool.
- Tạo patch từ commit hoặc từ các file đang sửa, và áp patch (vào working copy, vào index, hoặc thành commit).
- Archive một commit thành file zip hoặc tar; mở trang tạo pull request trên GitHub, GitLab, Bitbucket.
- Xem output của `git` trong lúc lệnh đang chạy.
- Tự fetch các repo đang mở mỗi 10 phút (đổi hoặc tắt trong Tools > Check Remotes for Updates). Không bao giờ hỏi mật khẩu.

### Sửa

- Discard và Unstage hiểu nhầm tên file như `[id].tsx` là pattern; Discard làm mất phần đang giải xung đột.

## 0.1.0

Bản đầu: status, log có graph, diff, stage từng hunk và từng dòng.
