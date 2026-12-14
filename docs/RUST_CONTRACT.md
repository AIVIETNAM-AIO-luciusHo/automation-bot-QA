# Hợp đồng R0 cho bản Rust

Bản đối chiếu dùng mã Python ở commit `2b8a568`. Hai tệp `golden/cases.json` và
`golden/expected.json` lưu 76 ca theo cùng thứ tự. Tên ca, Markdown, YAML và
issue giả nằm trong đầu vào. Fixture được rút từ `tests/fixtures/realcheck/tasks.md`,
các test parser/resolver/planner và backlog §7 đã trích trong
`docs/IMPLEMENTATION_TASKS.md`. Mỗi ca dùng repo `owner/repo`. Trường tùy chọn `source_file` đặt đường dẫn
nguồn tương đối, mặc định là `tasks.md`. Issue giả có `number`, `body`, tùy chọn `state` (mặc định
`open`) và `pull_request` như trong API. Fake cung cấp các login
`example-dev-1` đến `example-dev-3` và nhãn `backend`, `auth`, `database`.
Các trường tùy chọn `repo_status` và `repo_body` mô phỏng mã HTTP và JSON
của endpoint đọc repository. Issue giả được phân trang tối đa 100 hàng mỗi trang.

Đầu ra giữ task đã parse theo thứ tự dòng, diagnostics theo từng giai đoạn
(`code`, `line`, `level`, `task_id`), nội dung `plan.json` và
`PREVIEW.md`. Dòng đánh số từ 1, lỗi không có vị trí dùng `null`.
Khi Markdown có lỗi hoặc danh bạ không hợp lệ, ca có `status: BLOCK`,
`plan: null` và `preview_md: null`. Snapshot vẫn giữ tập task parser nhận
ra để đối chiếu. `MEMBERS_ERROR` là mã cấp ca do bộ sinh gán cho lỗi nạp
danh bạ. Python CLI báo lỗi danh bạ bằng văn bản. Nhãn không tồn tại tạo
`LABEL_MISSING` và chặn riêng task.

## Schema `plan.json`

Tất cả trường sau hiện diện trong JSON được Python sinh. Các chuỗi là UTF-8.
`PREVIEW.json` có cùng nội dung với `plan.json`.

| Trường | Kiểu và giá trị |
| --- | --- |
| `schema_version` | Chuỗi `"plan-v1"` |
| `repo` | Chuỗi `OWNER/REPO` |
| `source_file` | Đường dẫn Markdown tương đối với workspace, dùng dấu `/` |
| `items` | Mảng item, theo thứ tự task xuất hiện |
| `plan_sha256` | Chuỗi 64 chữ số hex thường |

| Trường của item | Kiểu và giá trị |
| --- | --- |
| `task_id` | Chuỗi ID của task |
| `action` | `CREATE`, `SKIP`, `BLOCK`. Python dành `UPDATE` cho M4, bản này có số lượng `UPDATE` bằng 0 |
| `title` | Chuỗi sau vô hiệu hóa và bỏ khoảng trắng hai đầu |
| `body` | Markdown hoàn chỉnh có LF cuối cho `CREATE` và `SKIP`, chuỗi rỗng cho `BLOCK` |
| `assignees`, `labels` | Mảng chuỗi, rỗng cho `BLOCK` |
| `issue_number` | Số nguyên của issue khớp marker khi `SKIP`, còn lại là `null` |
| `reasons` | Mảng chuỗi theo thứ tự phát sinh, rỗng cho `CREATE` |

## Marker và idempotency

```text
<!-- github-automation-bot: source=<source>; task_id=<ID>; schema=v1 -->
```

`source` là đường dẫn tương đối được percent-encode trên byte UTF-8, hex
viết hoa. Giữ nguyên ký tự ASCII chữ/số và `/._-~`. Marker ghi nguyên ID,
khi tìm khớp thì viết hoa ID và so chuỗi nguồn đã encode nguyên dạng.
Xét cả issue mở và đóng. Client Python bỏ qua hàng có `pull_request` là
dict không rỗng. Giá trị vắng mặt, `null` và dict rỗng được xử lý như issue.

Sau khi các bước kiểm tra qua, không thấy marker thì `CREATE`. Một marker
duy nhất trên dòng cuối của body hiện có sau khi bỏ khoảng trắng cuối
body, với cả dòng sau trim khớp mẫu, cho `SKIP`. Marker chỉ nằm ở vị trí
khác cho `FOREIGN_MARKER`. Từ hai lần xuất hiện trở lên cho
`DUPLICATE_MARKER`, kể cả lặp trên cùng issue. Hai trường hợp đó đều
`BLOCK`. Các lỗi xác thực được ưu tiên trước kết quả dò marker.

## Hash và chuẩn hóa

1. Bỏ duy nhất trường `plan_sha256` ở cấp plan. Giữ mọi trường còn lại,
   kể cả `null`, chuỗi rỗng và mảng rỗng.
2. Sắp xếp khóa object theo thứ tự từ điển mã điểm Unicode tại mọi cấp.
   Cấp plan có thứ tự `items`, `repo`, `schema_version`, `source_file`.
   Cấp item có thứ tự `action`, `assignees`, `body`, `issue_number`,
   `labels`, `reasons`, `task_id`, `title`. Giữ nguyên thứ tự mảng.
3. Ghi JSON compact với dấu phân cách `,` và `:`, không khoảng trắng
   định dạng, không LF cuối. Dùng quy tắc escape của Python
   `json.dumps(ensure_ascii=False)`. Giữ Unicode trực tiếp, không escape
   dấu `/`, escape dấu nháy kép, backslash và ký tự điều khiển JSON bắt
   buộc. Băm byte UTF-8 bằng SHA-256 rồi ghi hex thường.
4. Artifact JSON định dạng để đọc dùng khóa đã sắp xếp, thụt hai dấu cách
   và LF cuối. Hash lấy JSON compact ở trên.

Loader dùng UTF-8 nghiêm ngặt, bỏ BOM đầu tệp và chuyển CRLF hoặc CR
thành LF. Parser đánh số bằng `str.splitlines()`, nhận cả các ngắt dòng
Unicode mà Python hỗ trợ, và dựng nội dung nhiều dòng bằng LF. Tên trường,
tiêu đề cột và giá trị ưu tiên dùng casefold Unicode, đổi `đ` thành `d`,
NFD, bỏ ký tự có combining class khác 0 và gộp khoảng trắng. Tra tên/alias
trong danh bạ dùng NFC, sau đó casefold và gộp khoảng trắng, giữ dấu.
Giá trị task giữ dạng Unicode parser nhận được. Hash chưa có bước NFC
hay NFD riêng. Phần số của ID trong heading `TASK-<số>` nhận chữ số
thập phân Unicode (nhóm `Nd` như `\d` của Python) và giữ nguyên dạng
chữ số trong ID.

## Vô hiệu hóa nội dung do người dùng nhập

Python áp dụng cho tiêu đề, mô tả, từng tiêu chí nghiệm thu, Epic và từng
phụ thuộc. Đổi thành dấu cách các mã U+0000–0008, U+000B–001F,
U+007F–009F, U+200B–200F, U+202A–202E, U+2066–2069, rồi đổi `<` thành
`&lt;`. Tiếp theo, theo thứ tự, bọc backtick quanh `@` trước chữ/số
ASCII, `#` trước chữ số ASCII, cả cụm `://`, và dấu `!` ngay trước
`[`. Mục phân công do bot tạo dùng `@login` từ danh bạ đã phân giải.

## Sai khác có chủ ý của Rust

| Nợ và ca đối chiếu | Hành vi đích |
| --- | --- |
| M1.6, `comment-open-in-prose-debt`. Python coi dấu mở nằm giữa văn xuôi là comment không đóng và nuốt heading tiếp theo. | **Rust: hành vi mong muốn** — chỉ mở comment kéo dài khi `<!--` là token đầu tiên ngoài khoảng trắng trên dòng và nằm ngoài code. Giữ văn xuôi có dấu mở chưa đóng trên cùng dòng và giữ task kế tiếp. |
| M1.6, `tilde-separated-heading-debt` và `misspelled-heading`. Python bỏ qua `TASK ~ 002` và hiện đã cảnh báo với `TASKS-002`. | **Rust: hành vi mong muốn** — báo lỗi có số dòng cho heading task dùng dấu phân cách sai như `TASK ~ 002`, đồng thời giữ cảnh báo cho `TASKS-002`. |
| M1.6, `fence-four-space-indent-debt`. Python nhận fence thụt bốn dấu cách là fence mở. | **Rust: hành vi mong muốn** — ở cấp tài liệu, xem dòng thụt bốn dấu cách là code thụt lề. Heading hợp lệ bên dưới vẫn được parse. |
| M1.6, `comment-multiline-table` và `comment-field`. Hai ca nợ cũ hiện đã có `COMMENTED_TASK`. Với `comment-unclosed`, Python đặt cảnh báo tại dòng heading bị ẩn. | **Rust: hành vi mong muốn** — giữ một cảnh báo tại dòng mở cho mỗi comment thật chứa heading, bảng hoặc trường task, kể cả comment chưa đóng. Comment chưa đóng có thêm `UNCLOSED_COMMENT` tại dòng mở. Bỏ qua dữ liệu nằm trong comment. |
| Ranh giới comment/code, `comment-open-in-inline-code-debt`, `comment-closed-in-inline-code-debt` và `table-multibacktick-span-debt`. Python bỏ literal comment hoặc báo lỗi oan, và tách nhầm pipe trong code span nhiều backtick. | **Rust: hành vi mong muốn** — nhận diện đúng delimiter code span theo độ dài, giữ nguyên literal (kể cả `<br>`) và pipe trong span, nhận diện comment và fence theo ngữ cảnh bằng cùng bộ quét. Nhận fence ở đầu phần nhìn thấy của dòng sau khi comment đóng. |
| `neutralize-gh-number-and-sha-debt`, `neutralize-existing-code-span-debt` và `neutralize-mentions-references-urls`. Python giữ nguyên `GH-N` và SHA, còn việc chèn backtick mù ngữ cảnh có thể làm vỡ code span. Kế hoạch migration ghi nhận backlink `#1` ở E2E, nguyên nhân chưa xác định. | **Rust: hành vi mong muốn** — giữ nội dung hiển thị nhưng vô hiệu hóa `@`, tham chiếu `#N` kể cả `owner/repo#N`, `GH-N`, SHA được GitHub tự liên kết, URL và ảnh ngoài trong dữ liệu người dùng. Giữ phân công `@login` do bot sinh. Kiểm thử chuỗi đầu ra và kiểm tra backlink trên GitHub QA trước khi coi việc vô hiệu hóa là đạt. |

Các ca mang hậu tố `-debt` lưu hành vi Python thực tế. Test Rust cho các
sai khác có chủ ý cần kiểm tra hành vi đích trong bảng.

## Số đo cơ sở

```sh
UV_OFFLINE=1 UV_NO_SYNC=1 uv run python tools/bench_python.py
```

Máy Intel Core i5-12450HX (12 CPU logic), x86_64, Linux
6.6.87.2-microsoft-standard-WSL2, glibc 2.39, CPython 3.13.18.
Mỗi cỡ dùng một lượt làm nóng và bảy lượt đo, tính từ khi gọi CLI
`issues plan` đến khi CLI trả về. Phép đo gồm đọc fixture, parse, phân
giải, GitHub giả trong bộ nhớ, dựng hash và ghi ba artifact vào thư mục
tạm. Thời gian tạo fixture và kiểm tra artifact nằm ngoài khoảng đo.

| Task | Trung vị (ms) | Min (ms) | Max (ms) |
| ---: | ---: | ---: | ---: |
| 10 | 11.796 | 7.539 | 16.021 |
| 100 | 25.432 | 23.828 | 28.922 |
| 1000 | 153.862 | 76.342 | 188.631 |

Để sinh lại snapshot, chạy
`UV_OFFLINE=1 UV_NO_SYNC=1 uv run python tools/make_golden.py`.
Test pytest sinh vào thư mục tạm và so byte với `golden/expected.json`.

## Bộ quét vùng Markdown trong Rust

Rust dùng khoảng byte từ `pulldown-cmark` 0.13 để phân vùng code span, code
thụt lề, code fence và HTML. Bộ quét giữ quy tắc comment riêng của bot,
đánh dấu comment trên nguồn và phân tích lại phần Markdown lộ ra khi bỏ
comment. Cách này giữ số dòng gốc và áp dụng đúng ngữ cảnh cho heading hoặc
fence xuất hiện sau dấu đóng, kể cả khi còn bốn dấu cách thụt lề.

Parser heading, bảng và trường dùng cùng mặt nạ vùng. Bảng dùng cú pháp phân
cột của bot. Pipe trong code span là nội dung ô, kể cả với delimiter nhiều
backtick. Code block trong danh sách và blockquote cũng được che. Fence lồng
có thể kết thúc khi vùng chứa kết thúc trước phần văn bản tiếp theo.

Đối chiếu golden của lần thay bộ quét này có 68 ca khớp, 8 ca trong allowlist
hiện có và 0 ca mới vào allowlist.

### Hồi quy từ R2a
Tester độc lập (SHA `d55bdb1`) FAIL đúng một ca, Owner chọn merge và ghi nhận ở đây:
```markdown
<!-- ghi chú -->## TASK-1: Tiêu đề `
<!-- `
## TASK-2: Phải ẩn
```
Rust chỉ đọc `TASK-1`, phát `UNCLOSED_COMMENT` và `COMMENTED_TASK` tại
dòng 2. Test hồi quy cũng kiểm tra biến thể comment đóng cùng dòng
``<!-- - Owner: ` -->``, chỉ phát `COMMENTED_TASK` tại dòng 2.

## Lỗi đã biết của bộ quét Rust sau R2b (chưa sửa)
Tester độc lập (SHA `9422430`) FAIL hai ca cực hiếm; Owner chọn merge và ghi nhận (hành vi MONG MUỐN nêu bên dưới):
1. `<!-- note -->    <!--` rồi dòng trống và `## TASK-1: visible`: `<!--` sau 4 dấu cách nằm trong code thụt lề, chỉ đọc `TASK-1`, không cảnh báo. Hiện Rust báo `UNCLOSED_COMMENT` và `COMMENTED_TASK` ở dòng 1 và mất `TASK-1`.
2. `<!-- note -->` ngay trước một code span nhiều dòng chứa `<!-- - Owner: literal -->`: comment trong code span là literal, không có `COMMENTED_TASK`. Hiện Rust báo sai dòng 2 (Python cũng sai).
Cả hai cần comment đóng ngay trước cấu trúc code trên cùng dòng; nên thêm vào fuzz khi làm R4.

## Khác biệt có chủ ý của members.yaml trong Rust (chặt hơn Python, fail-closed)
Rust CHẶN (MEMBERS_ERROR) hai nhóm YAML hợp lệ mà Python chấp nhận, vì danh tính phải xác định không mơ hồ: tag tường minh (`!!str yes`, `!<tag:yaml.org,2002:str> dev-one`) và block scalar (`github: |-` hoặc `>`). Cách viết đúng: đặt login trong dấu nháy. Tester độc lập (SHA `b18085b`) xác nhận không có ca nào Rust gán nhầm người (54 ca định hướng và 5.000 mẫu ngẫu nhiên). Scalar thuần không phải chuỗi theo luật YAML 1.1 (`0b101`, `0xFF…`, `012`, `1_000`, `yes`, `~`, ngày) bị chặn ở cả hai bên.
