# Kế hoạch chuyển automation-bot sang Rust

Trạng thái: **bản nháp chờ Owner duyệt**. Chưa có dòng Rust nào được viết.
Quyết định của Owner (2026-12-11): mục tiêu là tốc độ xử lý nhiều task/repo; viết lại theo từng module và giữ bản Python làm chuẩn đối chiếu; chuyển Rust xong mới làm M4.

## 0. Sự thật cần nhớ
- Bot chủ yếu **chờ mạng GitHub**. Nút thắt là số request tuần tự, không phải CPU. Rust chỉ nhanh hơn rõ nếu **gọi song song có kiểm soát**; parse và hash là mili giây ở cả hai ngôn ngữ.
- Vì vậy mục tiêu "nhanh" được đo bằng: thời gian `plan` cho N task và M repo, số request GitHub (dùng phân trang và điều kiện `If-None-Match`/ETag), chứ không đo thời gian parse.
- Chưa có số đo cơ sở. **Việc đầu tiên là đo bản Python** (Giai đoạn R0); không đo thì không biết Rust có đáng không.
- Rủi ro lớn nhất: lệch hành vi an toàn (idempotency, fail-closed, plan hash). Chuẩn đối chiếu bắt buộc: cùng đầu vào thì **cùng `plan.json` và cùng `plan_sha256`** với bản Python.

## 1. Bất biến phải giữ nguyên (từ PLAN.md §3)
Mặc định dry-run, `write_enabled=false`; ghi cần `--write` và `--approve-hash` khớp hash tính lại; BLOCK thì từ chối cả plan; marker `<!-- github-automation-bot: source=…; task_id=…; schema=v1 -->` là dòng cuối body; khóa idempotency = repo + source + task_id; token chỉ từ biến môi trường `GITHUB_TOKEN` và không bao giờ vào log; client đọc chỉ GET, đúng một module được POST, không PUT/PATCH/DELETE; resolver không đoán danh tính; không theo chuyển hướng (đã bắt được `REDIRECT` khi repo đổi tên); nhãn thiếu là lỗi, không tự tạo.

## 2. Công nghệ đề xuất (cần xác nhận phiên bản khi bắt đầu)
Cargo workspace; `clap` (CLI), `serde` + `serde_json` + `serde_yaml` hoặc thay thế còn được bảo trì (YAML an toàn, chặn khóa trùng và lồng sâu), `reqwest` (rustls, **tắt redirect**), `tokio`, `sha2`, `thiserror`, `tracing`; test: `cargo test`, `wiremock` hoặc tương đương cho GitHub giả, `insta` cho snapshot; CI: `fmt`, `clippy -D warnings`, `cargo test`, `cargo deny`/`audit`. Không đặt tên crate/phiên bản cụ thể cho đến khi Tester kiểm trên crates.io.
Cấu trúc: crate `github-bot-core` (Task, Diagnostic, marker, planner, hash, thuần logic, không I/O), `github-bot-github` (client GET, executor: POST tạo issue và PATCH metadata), `github-bot-cli`. Tách thuần logic khỏi I/O để test và để song song hóa sau này.

## 3. Giai đoạn (mỗi giai đoạn: một hoặc vài PR, mỗi PR ≤15 file, Codex Coder + Tester độc lập)
| GĐ | Nội dung | Nghiệm thu |
|---|---|---|
| **R0** | Đóng băng chuẩn: tag bản Python; tạo bộ **golden** (đầu vào Markdown/YAML + `plan.json`, `PREVIEW.md`, diagnostics, hash) sinh từ bản Python; đo thời gian cơ sở; ghi hợp đồng dữ liệu (schema `plan.json`, định dạng marker, thứ tự khóa JSON, chuẩn hóa Unicode/CRLF) | Bộ golden có ≥ ca của 710 test hiện có; số đo cơ sở được lưu |
| **R1** | Khung workspace, CI, `Task`/`Diagnostic`, đọc file an toàn (chặn đường dẫn thoát, giới hạn kích thước) | CI xanh; test đường dẫn |
| **R2** | Parser Markdown (heading, bảng tiếng Việt, backlog §7, comment, code span) | Khớp 100% golden về tập task và diagnostics |
| **R3** | Resolver danh tính + `members.yaml` | Khớp golden; không đoán, ambiguity → BLOCK |
| **R4** | Marker, dựng body, bộ vô hiệu hóa mention/tham chiếu, planner, hash | **Cùng `plan_sha256` với Python trên toàn bộ golden** |
| **R5** | Client GitHub chỉ-đọc (phân trang, ETag, rate limit, Retry-After, không theo redirect), `validate --check-github` | Test với GitHub giả; chạy thật chỉ-đọc trên repo QA |
| **R6** | Executor ghi + audit log + `apply` | Test với GitHub giả (đua song song, lỗi giữa chừng); **E2E thật** theo RUNBOOK (Owner chạy, 2 task, repo QA) |
| **R7** | Song song hóa có kiểm soát (giới hạn đồng thời, backoff), benchmark so với R0 | Báo cáo số đo; hạn chế ghi tuần tự nếu thứ tự ảnh hưởng an toàn |
| **R8** | Phát hành: binary Linux (và Windows nếu cần), cập nhật README/CLAUDE.md/PLAN.md **khi Owner cho phép sửa**, giữ Python ở trạng thái "chuẩn đối chiếu, chỉ sửa lỗi" rồi lưu trữ | Owner nghiệm thu; sau đó mới mở M4 bằng Rust |

Quy tắc song song với R0: mọi lỗi tìm ra ở bản Python khi làm golden (nợ M1.6, GH-N/SHA, ranh giới comment/inline code) **không** được chép sang Rust. Mỗi lỗi được quyết: sửa trong hợp đồng R0 trước, hoặc ghi nhận rõ "Rust khác Python có chủ ý" kèm test.

## 4. Nợ kỹ thuật đã biết mà Rust nên giải đúng một lần
- Quét comment/code span/fence viết bằng một bộ tách token duy nhất, không dùng nhiều regex vá nhau (đã FAIL 3 vòng ở Python).
- Bộ vô hiệu hóa `@`, `#`, `://`, `GH-N`, SHA: E2E thật cho thấy vẫn lọt backlink tới `#1`; cần xác định nguyên nhân bằng thử trên repo QA trước khi cố định hợp đồng.
- Nhãn rỗng/toàn khoảng trắng; `pull_request` chỉ là PR khi là object không rỗng (đã có trong Python).
- Bảy rủi ro chỉ kiểm được trên GitHub thật (PLAN.md): đua `apply` song song, assignee bị bỏ im lặng (E2E đã cho thấy **không** xảy ra ở 2 task), Retry-After thật, quyền token, CRLF (đã thấy sạch), nhất quán chậm của `/issues` sau POST.

## 5. Quy trình vận hành (theo assignment.md)
Leader (Claude) chỉ lập kế hoạch, giao việc, đọc báo cáo, kiểm Git metadata; không đọc code. Codex Coder viết, Codex Tester độc lập kiểm trên đúng SHA, tối đa 2 vòng rồi BLOCKED. Leader commit (Codex không ghi được `.git`). Mỗi PR một việc, ≤15 file, không push `main`. Pipeline tự động (`run.sh`) hiện nằm ở thư mục tạm; nên lưu vào repo dưới `tools/` khi Owner đồng ý. Cần thêm `rustup`/`cargo` vào môi trường Codex: sandbox của Codex **không có mạng**, nên Leader phải `cargo fetch`/`cargo vendor` trước mỗi worktree, hoặc dùng cache cục bộ. Đây là rủi ro chưa kiểm chứng, thử ở R1.

## 6. Cần Owner quyết ở bước tiếp
1. Duyệt kế hoạch này (và có đồng ý đưa vào git dưới `docs/` ở một PR riêng).
2. Rust sống ở đâu: **cùng repo** (thư mục `rust/`, Python giữ nguyên làm chuẩn) hay repo mới. Đề xuất: cùng repo để dùng chung golden và CI.
3. Nền tảng đích: chỉ Linux/WSL hay cả Windows.
4. Có chạy thử song song hóa trên repo thật không (ảnh hưởng quota GitHub).

## 7. Chưa kiểm chứng
Mức tăng tốc thật (chưa có số đo cơ sở), khả năng Codex build Rust offline, phiên bản crate cụ thể, hành vi `Retry-After` thật, và nguyên nhân backlink `#1`.
