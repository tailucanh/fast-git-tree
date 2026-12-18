# Changelog

## 0.3.0 - 2026-12-18

Tìm trong diff, custom actions, Git LFS, subtree và ảnh Gravatar (tuỳ chọn); app nhẹ hơn nhiều về RAM và GPU.

### Mới

- Bôi đen và copy chữ trong diff của commit: kéo chuột qua nhiều dòng, nháy đúp chọn từ, nháy ba lần chọn dòng, Shift+click, Ctrl+A, Ctrl+C và mục **Copy** ở menu chuột phải. Trong File Status, Ctrl+C copy các dòng đang chọn để stage.
- Tìm trong diff (Ctrl+F): không phân biệt hoa thường, tô mọi chỗ khớp, Enter / F3 / Shift+F3 để đi qua từng chỗ, diff tự cuộn tới chỗ đang xem.
- Custom actions như SourceTree (Tools → Custom Actions…): chạy chương trình của bạn với `$REPO`, `$SHA`, `$FILE`, từ menu Actions hoặc menu chuột phải của commit và file; chạy trong khung tiến trình (hiện kết quả in ra) hoặc trong cửa sổ riêng.
- Git LFS (Repository → Git LFS): track / untrack pattern, cài LFS cho riêng repo (`git lfs install --local`), fetch / pull / prune nội dung LFS.
- Subtree (Repository → Subtrees…): thêm hoặc liên kết subtree, pull, push, bỏ liên kết; liên kết lưu trong cấu hình git của repo.
- Ảnh Gravatar (Tools → Gravatar Pictures), mặc định tắt: e-mail chỉ gửi đi dưới dạng mã băm SHA-256, ảnh giữ 7 ngày trên đĩa.

### Hiệu năng

Đo trên repo jadx, so với 0.2.0 (RAM là private working set, cột Memory của Task Manager):

- RAM khi để yên: 83 → 51 MB. Font Trung (`msyh.ttc`) và Hàn (`malgun.ttf`) nặng 33 MB, giờ chỉ được đọc khi gặp chữ cần đến chúng.
- RAM sau khi cuộn một diff lớn: 111 → 72 MB. Diff và blame chỉ giữ chữ đã dàn trang của các dòng gần chỗ đang xem (trước đây giữ tới 6.000 dòng).
- GPU khi cuộn: 1.473 → 308 ms cho cùng một lượt cuộn; CPU 5,8 → 1,5 s. Mỗi khung hình vẽ bằng khoảng 36 lệnh thay vì 158: các dòng của log, danh sách file, sidebar, diff và blame không còn mỗi dòng một vùng cắt riêng.
- Khi để yên app không vẽ lại và không dùng GPU. Phần RAM còn lại phần lớn là của driver OpenGL: một app egui trống chiếm khoảng 80 MB trên cùng máy.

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
