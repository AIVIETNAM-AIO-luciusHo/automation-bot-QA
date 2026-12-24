# Dùng github-bot bản Rust (thử nghiệm)

## Chưa kiểm chứng

**Chưa từng chạy `issues apply` bằng Rust với GitHub thật.** Owner cần kiểm chứng trên repo QA theo [danh sách kiểm chuyển đổi](RUST_CUTOVER.md). Python vẫn là bản mặc định.

## Cài và build trên Linux

Cài Rust stable và Cargo bằng rustup. Từ thư mục gốc của dự án, chạy trong Bash:

```bash
rustup toolchain install stable --profile minimal
(cd rust && cargo build --release)
bot="${CARGO_TARGET_DIR:-rust/target}/release/github-bot"
"$bot" --version
```

Binary mặc định nằm ở `rust/target/release/github-bot`. Nếu đặt `CARGO_TARGET_DIR` tuyệt đối, binary nằm trong `release/` dưới thư mục đó. Có thể chạy trực tiếp mà không cần cài toàn hệ thống.

Workflow `rust-release.yml` chạy thủ công hoặc khi đẩy tag `v*`. Nếu dùng artifact `github-bot-linux`, giải nén, so sánh `sha256sum github-bot` với SHA-256 của binary trong log cùng lần chạy, rồi cấp quyền bằng `chmod +x github-bot` và đặt `bot` trỏ tới file đó.

## Lệnh và cờ

Cú pháp từ `--help` của binary, với phần mô tả rút gọn:

```text
github-bot <COMMAND>
github-bot issues <COMMAND>
github-bot issues validate --input <INPUT> [--concurrency <CONCURRENCY>] [--members <MEMBERS>] [--check-github] [--repo <REPO>]
github-bot issues plan --input <INPUT> [--concurrency <CONCURRENCY>] --members <MEMBERS> --repo <REPO> --output-dir <OUTPUT_DIR>
github-bot issues sync --input <INPUT> --members <MEMBERS> --repo <REPO> --output-dir <OUTPUT_DIR>
github-bot issues sync-apply --plan <SYNC_PLAN> --repo <REPO> [--approve-hash <APPROVE_HASH>] [--write]
github-bot issues apply --plan <PLAN> --repo <REPO> [--approve-hash <APPROVE_HASH>] [--write]
```

- Dùng `-h` hoặc `--help` ở mọi cấp. Cả `github-bot` và `github-bot issues` có lệnh con `help`. Dùng `github-bot -V` hoặc `github-bot --version` để xem phiên bản.
- `validate` mặc định ngoại tuyến. Thêm `--check-github` thì phải có cả `--members` và `--repo`.
- `plan` chỉ đọc GitHub. Với `validate` và `plan`, `--concurrency` giới hạn số GET đồng thời từ 1 đến 32, mặc định 8.
- `sync` chỉ đọc GitHub: so task với issue đã tạo, ghi `SYNC_REPORT.md`, `sync_report.json` và `sync_plan.json` (in `sync_sha256`). Trạng thái: `UNCHANGED`, `DRIFT`, `CONFLICT`, `MISSING`, `ORPHAN`.
- `sync-apply` chỉ cập nhật metadata (title, thêm assignee/nhãn thiếu) của issue `DRIFT`; không sửa body, không đóng/xóa/mở lại, không tạo nhãn. Cần `--write` và `--approve-hash` bằng `sync_sha256`. Plan có `CONFLICT` hoặc `ORPHAN` ở bất kỳ mục nào bị từ chối cả plan. Thiếu `--write` báo `WRITE_REQUIRED`. Phần body khác và assignee/nhãn thừa chỉ được báo là "cần xử lý tay". Chưa chạy thật với GitHub.
- `apply` chạy tuần tự. Mặc định hash rỗng. Để ghi, phải có cả `--write` và `--approve-hash` khớp hash tính lại. Thiếu `--write` sẽ báo `WRITE_REQUIRED`.

## Quy trình an toàn cho Owner trên repo QA

Dùng cùng phiên Bash ở thư mục gốc. Thay tên repo và đường dẫn bằng dữ liệu QA. Chọn thư mục kết quả mới trong workspace để tránh đọc nhầm plan cũ. Dừng nếu bất kỳ lệnh nào trả mã khác 0.

```bash
repo='OWNER/REPO-QA'
dir='qa-plan-01'
"$bot" issues validate --input tasks.md --members members.yaml
```

Nhập token khi được hỏi. Không dán token vào dòng lệnh hoặc lưu trong file. Ví dụ dưới đây chỉ đưa token vào môi trường của tiến trình con.

```bash
(
  set -e
  read -rs -p 'GITHUB_TOKEN: ' GITHUB_TOKEN
  printf '\n'
  export GITHUB_TOKEN
  "$bot" issues plan --input tasks.md --members members.yaml \
    --repo "$repo" --output-dir "$dir"
)
```

Đọc **`qa-plan-01/PREVIEW.md`** và đối chiếu với `plan.json`. Kiểm tra repo, nguồn, từng `CREATE`, nội dung, người nhận, nhãn và các issue `SKIP`. Một `BLOCK` chặn cả plan. Chỉ sau khi duyệt, nhập thủ công `plan_sha256` gồm 64 ký tự hex thường đã đối chiếu với kết quả lệnh plan. Không tự lấy hash từ file lúc ghi.

```bash
(
  set -e
  read -r -p 'plan_sha256 đã duyệt: ' approved
  read -rs -p 'GITHUB_TOKEN: ' GITHUB_TOKEN
  printf '\n'
  export GITHUB_TOKEN
  "$bot" issues apply --plan "$dir/plan.json" --repo "$repo" \
    --approve-hash "$approved" --write
)
```

**Repo đổi tên** có thể gây `REDIRECT`. Bot không theo chuyển hướng. Xác minh tên chính thức, sửa `--repo`, lập lại plan và duyệt lại hash. Khi gặp `STALE_PLAN` hoặc lỗi giữa chừng, kiểm tra issue thực tế và nhật ký trước khi lập lại plan. Một số issue có thể đã được tạo.

## Mã thoát

| Mã | Ý nghĩa |
| --- | --- |
| 0 | Thành công. Cảnh báo riêng lẻ không làm validate thất bại. |
| 1 | Kiểm tra có lỗi, plan bị chặn hoặc thực thi thất bại, kể cả lỗi ghi nhật ký trong lúc xử lý. |
| 2 | Sai cú pháp, lỗi đọc/ghi file, cấu hình hoặc từ chối trước khi thực thi, ví dụ hash duyệt không khớp. |

## Khác biệt có chủ ý so với Python

Theo [hợp đồng Rust](RUST_CONTRACT.md), Rust chặn thêm nhiều trường hợp khi không thể xác minh an toàn.

- **Danh bạ**. `members.yaml` bị chặn với `MEMBERS_ERROR` nếu dùng tag YAML tường minh như `!!str` hoặc chuỗi dạng khối như `|-`, `>`. Viết login trên một dòng trong dấu nháy.
- **Marker**. Rust nhận chữ số Unicode Nd nguyên dạng trong ID, bỏ qua ví dụ trong code khi dò marker và vẫn xét dòng cuối sau trim. Khi apply, Rust chặn thêm các ca khác hoa thường trên toàn body, Unicode NFC/NFD và nguồn khác repo. Số issue bằng 0 cũng bị chặn.
- **Markdown**. Rust báo lỗi kèm số dòng cho `TASK ~ 002`, giữ cảnh báo cho `TASKS-002`. Dấu mở comment giữa văn xuôi không nuốt task tiếp theo. Comment thật chứa dữ liệu task bị bỏ qua và cảnh báo tại dòng mở, thêm `UNCLOSED_COMMENT` nếu chưa đóng. Fence thụt bốn dấu cách ở cấp tài liệu là code thụt lề.
- **Nội dung code**. Rust giữ nguyên code span, kể cả nhiều backtick, pipe, `<br>`, comment, mention và URL. Bộ quét nhận fence sau comment đóng. Ngoài code, Rust xử lý escape và dùng thực thể HTML khi cần tránh ghép backtick.

## Lỗi đã biết còn lại

1. **R2b**. Với `<!-- note -->    <!--` rồi một dòng trống và `## TASK-1: visible`, Rust hiểu nhầm code thụt bốn dấu cách là comment, báo `UNCLOSED_COMMENT` và `COMMENTED_TASK` ở dòng 1 rồi bỏ mất task.
2. **R2b**. Nếu `<!-- note -->` đứng ngay trước code span nhiều dòng trên cùng dòng mở, comment literal `<!-- - Owner: literal -->` trong span có thể gây cảnh báo sai `COMMENTED_TASK` ở dòng 2. Python cũng gặp lỗi này.
3. **R4**. Chạy `neutralize()` hai lần có thể làm đổi nội dung code khi U+200B đứng ngay trước ba dấu cách và span nhiều dòng chứa `#1`, hoặc trước fence `~~~` xen các dòng `@a`. Lần đầu biến U+200B thành dấu cách, làm thay đổi cách nhận diện code lần sau. Planner chỉ chạy một lần.
4. **R6, cả hai bản**. Marker bị sửa tay có khoảng trắng hoặc tab thừa bên trong, chẳng hạn hai dấu cách trước `task_id=`, có thể không được nhận ra khi apply và dẫn đến tạo issue trùng. Giữ nguyên marker do bot tạo.
